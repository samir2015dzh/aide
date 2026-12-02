package provider

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

type gitSubSpec struct {
	boolLong   map[string]bool
	valLong    map[string]bool
	optValLong map[string]bool
	boolShort  string
	valShort   string
	allowNum   bool // allow bare -<digits> (e.g. git log -5)
}

func setOf(names ...string) map[string]bool {
	m := make(map[string]bool, len(names))
	for _, n := range names {
		m[n] = true
	}
	return m
}

var readonlyGitSpecs = map[string]gitSubSpec{
	"status": {
		boolLong: setOf(
			"--short", "--branch", "--show-stash", "--long",
			"--no-renames", "--renames", "--ignored",
			"--ahead-behind", "--no-ahead-behind", "--no-column",
		),
		optValLong: setOf(
			"--porcelain", "--untracked-files", "--ignore-submodules",
			"--column", "--ignored",
		),
		boolShort: "sbz",
		// -u can be bare (-u), attached (-uno / -uall), or omitted.
		valShort: "",
	},
	"diff": {
		boolLong: setOf(
			"--cached", "--staged", "--stat", "--numstat", "--shortstat", "--summary",
			"--name-only", "--name-status", "--patch", "--no-patch", "--raw",
			"--compact-summary", "--check", "--color", "--no-color",
			"--ignore-space-at-eol", "--ignore-space-change", "--ignore-all-space",
			"--ignore-blank-lines", "--ignore-cr-at-eol", "--minimal", "--patience",
			"--histogram", "--no-renames", "--full-index", "--binary",
			"--no-ext-diff", "--no-textconv", "--no-prefix", "--exit-code", "--quiet",
			"--dirstat", "--cumulative", "--submodule", "--word-diff",
			"--function-context", "--break-rewrites", "--find-renames",
			"--find-copies", "--find-copies-harder", "--irreversible-delete",
			"--color-moved", "--no-color-moved", "--merge-base",
			"--ours", "--theirs", "--base", "--cc", "--ita-invisible-in-index",
		),
		valLong: setOf(
			"--diff-filter", "--unified", "--diff-algorithm", "--inter-hunk-context",
			"--src-prefix", "--dst-prefix", "--line-prefix", "--ws-error-highlight",
		),
		optValLong: setOf(
			"--stat", "--dirstat", "--unified", "--abbrev", "--color", "--word-diff",
			"--diff-algorithm", "--find-renames", "--find-copies", "--relative",
			"--submodule", "--color-moved", "--inter-hunk-context", "--src-prefix",
			"--dst-prefix", "--line-prefix", "--diff-filter", "--ignore-submodules",
			"--ws-error-highlight",
		),
		boolShort: "pwbuWMRc",
		valShort:  "USGC",
	},
	"log": {
		boolLong: setOf(
			"--oneline", "--stat", "--numstat", "--shortstat", "--summary",
			"--name-only", "--name-status", "--patch", "--no-patch", "--raw",
			"--graph", "--decorate", "--no-decorate", "--all", "--branches",
			"--tags", "--remotes", "--first-parent", "--merges", "--no-merges",
			"--reverse", "--topo-order", "--date-order", "--author-date-order",
			"--parents", "--children", "--full-history", "--simplify-by-decoration",
			"--follow", "--abbrev-commit", "--no-abbrev-commit", "--full-diff",
			"--color", "--no-color", "--notes", "--no-notes", "--no-ext-diff",
			"--no-textconv", "--no-mailmap", "--left-right", "--cherry-mark",
			"--cherry-pick", "--boundary", "--dense", "--sparse", "--source",
			"--quiet", "--regexp-ignore-case", "--fixed-strings", "--extended-regexp",
			"--all-match", "--invert-grep", "--cc", "--no-renames", "--check",
			"--compact-summary",
		),
		valLong: setOf(
			"--max-count", "--skip", "--since", "--after", "--until", "--before",
			"--author", "--committer", "--grep", "--pretty", "--format", "--date",
			"--diff-filter", "--max-parents", "--min-parents", "--glob", "--exclude",
			"--unified",
		),
		optValLong: setOf(
			"--pretty", "--format", "--date", "--decorate", "--abbrev", "--color",
			"--stat", "--dirstat", "--unified", "--branches", "--tags", "--remotes",
			"--relative", "--diff-filter", "--word-diff", "--submodule", "--no-walk",
			"--ancestry-path",
		),
		boolShort: "psimcwWb",
		valShort:  "nUGSC",
		allowNum:  true,
	},
	"show": {
		boolLong: setOf(
			"--oneline", "--stat", "--numstat", "--shortstat", "--summary",
			"--name-only", "--name-status", "--patch", "--no-patch", "--raw",
			"--decorate", "--no-decorate", "--abbrev-commit", "--no-abbrev-commit",
			"--color", "--no-color", "--notes", "--no-notes", "--no-ext-diff",
			"--no-textconv", "--no-mailmap", "--quiet", "--cc", "--no-renames",
			"--check", "--compact-summary", "--ignore-space-at-eol",
			"--ignore-space-change", "--ignore-all-space", "--ignore-blank-lines",
			"--word-diff",
		),
		valLong: setOf(
			"--pretty", "--format", "--date", "--diff-filter", "--unified",
		),
		optValLong: setOf(
			"--pretty", "--format", "--date", "--decorate", "--abbrev", "--color",
			"--stat", "--dirstat", "--unified", "--relative", "--diff-filter",
			"--word-diff", "--submodule",
		),
		boolShort: "psimcwWb",
		valShort:  "UGSC",
	},
	"rev-parse": {
		boolLong: setOf(
			"--abbrev-ref", "--short", "--verify", "--quiet", "--symbolic",
			"--symbolic-full-name", "--show-toplevel", "--show-prefix", "--show-cdup",
			"--show-superproject-working-tree", "--git-dir", "--git-common-dir",
			"--absolute-git-dir", "--is-inside-git-dir", "--is-inside-work-tree",
			"--is-bare-repository", "--is-shallow-repository", "--show-object-format",
			"--revs-only", "--no-revs", "--flags", "--no-flags", "--all",
			"--branches", "--tags", "--remotes", "--head",
		),
		optValLong: setOf(
			"--abbrev-ref", "--short", "--branches", "--tags", "--remotes",
			"--show-object-format",
		),
		boolShort: "q",
	},
	"ls-files": {
		boolLong: setOf(
			"--cached", "--deleted", "--modified", "--others", "--ignored",
			"--stage", "--unmerged", "--killed", "--directory", "--no-empty-directory",
			"--eol", "--full-name", "--abbrev", "--deduplicate", "--exclude-standard",
			"--error-unmatch", "--recurse-submodules", "--sparse", "--debug",
		),
		valLong:    setOf("--exclude", "--format"),
		optValLong: setOf("--abbrev", "--format"),
		boolShort:  "cdmoiskuzt",
		valShort:   "x",
	},
	"blame": {
		boolLong: setOf(
			"--porcelain", "--line-porcelain", "--incremental", "--show-stats",
			"--show-name", "--show-number", "--show-email", "--suppress-blank-empty",
			"--minimal", "--root", "--score-debug", "--first-parent", "--no-progress",
			"--color-lines", "--color-by-age", "--no-mailmap",
		),
		valLong:    setOf("--date", "--since", "--reverse"),
		optValLong: setOf("--abbrev", "--date"),
		boolShort:  "bltsfnwecpMC",
		valShort:   "L",
	},
	"shortlog": {
		boolLong: setOf(
			"--numbered", "--summary", "--email", "--no-email", "--all",
			"--branches", "--tags", "--remotes", "--no-merges", "--merges",
			"--first-parent", "--committer", "--no-mailmap",
		),
		valLong: setOf(
			"--format", "--group", "--since", "--until", "--after", "--before",
			"--max-count", "--author", "--committer", "--grep",
		),
		optValLong: setOf("--format", "--group"),
		boolShort:  "nsewc",
		allowNum:   true,
	},
	"describe": {
		boolLong: setOf(
			"--dirty", "--broken", "--all", "--tags", "--contains",
			"--exact-match", "--debug", "--long", "--always", "--first-parent",
		),
		valLong:    setOf("--abbrev", "--candidates", "--match", "--exclude"),
		optValLong: setOf("--dirty", "--broken", "--abbrev", "--candidates"),
	},
}

var (
	gitBranchBoolFlags = setOf(
		"--all", "--remotes", "--verbose", "--list", "--show-current",
		"--no-abbrev", "--color", "--no-color", "--ignore-case", "--omit-empty",
		"--no-column", "--quiet",
	)
	gitBranchValFlags = setOf(
		"--contains", "--no-contains", "--points-at", "--sort", "--format",
		"--merged", "--no-merged",
	)
	gitBranchOptValFlags = setOf("--abbrev", "--color", "--column")

	gitTagBoolFlags = setOf(
		"--list", "--color", "--no-color", "--ignore-case", "--omit-empty", "--no-column",
	)
	gitTagValFlags = setOf(
		"--contains", "--no-contains", "--points-at", "--sort", "--format",
		"--merged", "--no-merged",
	)
	gitTagOptValFlags = setOf("--color", "--column")
)

func isAllDigits(s string) bool {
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

func hasParentSegment(p string) bool {
	norm := strings.ReplaceAll(p, `\`, "/")
	for _, seg := range strings.Split(norm, "/") {
		if seg == ".." {
			return true
		}
	}
	return false
}

func hasWinDrive(p string) bool {
	if filepath.VolumeName(p) != "" {
		return true
	}
	return len(p) >= 2 && isDriveLetter(p[0]) && p[1] == ':'
}

// ValidateReadOnlyGit verifies that a git subcommand and its arguments are
// strictly read-only using exact per-subcommand option whitelists (preventing
// Git unique-prefix option abbreviation and bundled short-option bypasses) and
// validates that all workspace/path arguments stay inside cleanWork when
// resolved relative to baseDir.
func ValidateReadOnlyGit(cleanWork, baseDir, subcmd string, args []string, requireTagList bool) error {
	if cleanWork == "" {
		return errors.New("workspace root is empty")
	}
	if baseDir == "" {
		baseDir = cleanWork
	}
	switch subcmd {
	case "branch":
		return validateGitBranchArgs(args)
	case "tag":
		return validateGitTagArgs(args, requireTagList)
	case "remote":
		return validateGitRemoteArgs(args)
	}
	spec, ok := readonlyGitSpecs[subcmd]
	if !ok {
		return fmt.Errorf("git subcommand %q is not allowed (read-only only)", subcmd)
	}

	var preDashArgs []string
	var postDashArgs []string
	afterDashDash := false
	for i := 0; i < len(args); i++ {
		a := args[i]
		if afterDashDash {
			postDashArgs = append(postDashArgs, a)
			continue
		}
		if a == "--" {
			afterDashDash = true
			continue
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
				continue
			case spec.optValLong[name]:
				continue
			case spec.valLong[name]:
				if !hasEq {
					if i+1 >= len(args) {
						return fmt.Errorf("git flag %q requires a value", a)
					}
					i++
				}
				continue
			default:
				return fmt.Errorf("flag %q is not allowed in read-only git %s", a, subcmd)
			}
		}
		if strings.HasPrefix(a, "-") && len(a) > 1 {
			if spec.allowNum && isAllDigits(a[1:]) {
				continue
			}
			// status -u / -uno / -unormal / -uall
			if subcmd == "status" && (a == "-u" || a == "-uno" || a == "-unormal" || a == "-uall") {
				continue
			}
			okShort := true
			for j := 1; j < len(a); j++ {
				ch := a[j]
				if strings.IndexByte(spec.boolShort, ch) >= 0 {
					continue
				}
				if strings.IndexByte(spec.valShort, ch) >= 0 {
					if j == len(a)-1 {
						if i+1 >= len(args) {
							return fmt.Errorf("git flag %q requires a value", a)
						}
						i++
					}
					// Remaining bytes in this token are the flag's value.
					break
				}
				okShort = false
				break
			}
			if !okShort {
				return fmt.Errorf("flag %q is not allowed in read-only git %s", a, subcmd)
			}
			continue
		}
		preDashArgs = append(preDashArgs, a)
	}

	for _, a := range preDashArgs {
		if err := validateGitArgPath(cleanWork, baseDir, a, false); err != nil {
			return err
		}
	}
	for _, a := range postDashArgs {
		if err := validateGitArgPath(cleanWork, baseDir, a, true); err != nil {
			return err
		}
	}
	return nil
}

func validateGitBranchArgs(args []string) error {
	hasList := false
	afterDashDash := false
	var pos []string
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
		if strings.HasPrefix(a, "--") {
			name := a
			hasEq := false
			if eq := strings.IndexByte(a, '='); eq >= 0 {
				name = a[:eq]
				hasEq = true
			}
			switch {
			case !hasEq && gitBranchBoolFlags[name]:
				if name == "--list" {
					hasList = true
				}
			case gitBranchOptValFlags[name]:
			case gitBranchValFlags[name]:
				if name == "--contains" || name == "--no-contains" || name == "--points-at" || name == "--merged" || name == "--no-merged" {
					hasList = true
				}
				if !hasEq {
					if i+1 >= len(args) {
						return fmt.Errorf("flag %q requires a value in read-only git branch", a)
					}
					i++
				}
			default:
				return fmt.Errorf("flag %q is not allowed in read-only git branch", a)
			}
			continue
		}
		if strings.HasPrefix(a, "-") && len(a) > 1 {
			for j := 1; j < len(a); j++ {
				ch := a[j]
				if strings.IndexByte("arvlqi", ch) < 0 {
					return fmt.Errorf("flag %q is not allowed in read-only git branch", a)
				}
				if ch == 'l' {
					hasList = true
				}
			}
			continue
		}
		pos = append(pos, a)
	}
	if len(pos) > 0 && !hasList {
		return fmt.Errorf("positional branch argument %q requires -l/--list in read-only mode", pos[0])
	}
	return nil
}

func validateGitTagArgs(args []string, requireList bool) error {
	hasList := false
	afterDashDash := false
	var pos []string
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
		if strings.HasPrefix(a, "--") {
			name := a
			hasEq := false
			if eq := strings.IndexByte(a, '='); eq >= 0 {
				name = a[:eq]
				hasEq = true
			}
			switch {
			case !hasEq && gitTagBoolFlags[name]:
				if name == "--list" {
					hasList = true
				}
			case gitTagOptValFlags[name]:
			case gitTagValFlags[name]:
				if name == "--contains" || name == "--no-contains" || name == "--points-at" || name == "--merged" || name == "--no-merged" {
					hasList = true
				}
				if !hasEq {
					if i+1 >= len(args) {
						return fmt.Errorf("flag %q requires a value in read-only git tag", a)
					}
					i++
				}
			default:
				return fmt.Errorf("flag %q is not allowed in read-only git tag", a)
			}
			continue
		}
		if strings.HasPrefix(a, "-") && len(a) > 1 {
			if a == "-n" || (strings.HasPrefix(a, "-n") && isAllDigits(a[2:])) {
				continue
			}
			for j := 1; j < len(a); j++ {
				ch := a[j]
				if ch != 'l' && ch != 'i' {
					return fmt.Errorf("flag %q is not allowed in read-only git tag", a)
				}
				if ch == 'l' {
					hasList = true
				}
			}
			continue
		}
		pos = append(pos, a)
	}
	if (requireList || len(pos) > 0) && !hasList {
		return errors.New("git tag requires -l/--list in read-only mode")
	}
	return nil
}

func validateGitRemoteArgs(args []string) error {
	if len(args) == 0 {
		return nil
	}
	switch args[0] {
	case "-v", "--verbose":
		if len(args) != 1 {
			return fmt.Errorf("unexpected arguments after git remote %s", args[0])
		}
		return nil
	case "show":
		hasNoQuery := false
		hasRemote := false
		for _, a := range args[1:] {
			if strings.HasPrefix(a, "-") {
				if a != "-n" {
					return fmt.Errorf("flag %q is not allowed for git remote show", a)
				}
				hasNoQuery = true
				continue
			}
			if strings.Contains(a, "://") || strings.ContainsAny(a, `:/\`) {
				return fmt.Errorf("remote target %q must be a configured remote name", a)
			}
			hasRemote = true
		}
		if !hasNoQuery || !hasRemote {
			return errors.New("git remote show requires -n and a remote name in read-only mode")
		}
		return nil
	case "get-url":
		hasRemote := false
		for _, a := range args[1:] {
			if strings.HasPrefix(a, "-") {
				if a != "--push" && a != "--all" {
					return fmt.Errorf("flag %q is not allowed for git remote get-url", a)
				}
				continue
			}
			if strings.Contains(a, "://") || strings.ContainsAny(a, `:/\`) {
				return fmt.Errorf("remote target %q must be a configured remote name", a)
			}
			hasRemote = true
		}
		if !hasRemote {
			return errors.New("git remote get-url requires a remote name")
		}
		return nil
	default:
		return fmt.Errorf("mutating or unknown git remote subcommand %q is not allowed", args[0])
	}
}

func validateGitArgPath(cleanWork, baseDir, arg string, afterDashDash bool) error {
	p := arg
	isPathspec := false
	topRelative := false
	if strings.HasPrefix(p, ":") {
		if afterDashDash || strings.HasPrefix(p, ":(") || strings.HasPrefix(p, ":/") || strings.HasPrefix(p, ":!") || strings.HasPrefix(p, ":^") {
			isPathspec = true
			rest := p[1:]
			if strings.HasPrefix(rest, "(") {
				end := strings.IndexByte(rest, ')')
				if end < 0 {
					return fmt.Errorf("malformed git pathspec %q", arg)
				}
				magic := rest[1:end]
				for _, tok := range strings.Split(magic, ",") {
					if strings.TrimSpace(tok) == "top" {
						topRelative = true
					}
				}
				rest = rest[end+1:]
			} else {
				if strings.ContainsRune(rest, '/') {
					// Leading ":/" magic is top-relative.
					for _, ch := range rest {
						if ch == '/' {
							topRelative = true
							break
						}
						if ch != '!' && ch != '^' && ch != '*' {
							break
						}
					}
				}
				rest = strings.TrimLeft(rest, "/!^*")
			}
			p = rest
			if p == "" {
				return nil
			}
		}
	}
	if strings.HasPrefix(p, "/") || strings.HasPrefix(p, `\`) || strings.HasPrefix(p, "~") ||
		filepath.IsAbs(p) || hasWinDrive(p) || hasParentSegment(p) {
		return fmt.Errorf("git argument %q escapes workspace root", arg)
	}
	root := baseDir
	if topRelative {
		root = cleanWork
	}
	target := filepath.Join(root, p)
	if afterDashDash || isPathspec {
		if !InsideDir(cleanWork, target) {
			return fmt.Errorf("git path %q escapes workspace root", arg)
		}
		return nil
	}
	// Pre-"--" argument: if it exists relative to baseDir (or cleanWork),
	// ensure resolving symlinks/junctions stays inside cleanWork.
	if _, err := os.Lstat(target); err == nil {
		if !InsideDir(cleanWork, target) {
			return fmt.Errorf("git path %q escapes workspace root", arg)
		}
	}
	if root != cleanWork {
		if alt := filepath.Join(cleanWork, p); alt != target {
			if _, err := os.Lstat(alt); err == nil && !InsideDir(cleanWork, alt) {
				return fmt.Errorf("git path %q escapes workspace root", arg)
			}
		}
	}
	return nil
}
