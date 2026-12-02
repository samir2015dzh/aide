// Package agyignore loads and evaluates project-level .antigravityignore files
// (ticket #216; ported from agy-dart context/lib/ignore-rules.js).
//
// Matching uses linear-time dynamic programming and two-pointer glob evaluation
// with zero regular-expression compilation, making rule evaluation immune to
// catastrophic backtracking (ReDoS). Files missing, unreadable, or exceeding
// MaxBytes fail open.
package agyignore

import (
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"unicode/utf8"
)

const (
	// FileName is the ignore list file placed at a project or workspace root.
	FileName = ".antigravityignore"

	// MaxBytes bounds .antigravityignore size; larger files fail open.
	MaxBytes = 64 * 1024

	// DefaultTemplate is a starter .antigravityignore template for projects.
	DefaultTemplate = "# Build & dependency directories\nnode_modules/\ndist/\nbuild/\nout/\ntarget/\n.next/\ncoverage/\n*.min.js\n*.map\n"

	maxCacheEntries = 64
)

type rule struct {
	negated  bool
	dirOnly  bool
	anchored bool
	segments []string
}

// Rules is an immutable compiled .antigravityignore rule set.
type Rules struct {
	rules           []rule
	caseInsensitive bool
}

type cacheEntry struct {
	mtimeNano int64
	size      int64
	rules     *Rules
}

var (
	cacheMu    sync.Mutex
	cacheOrder []string
	cacheMap   = map[string]cacheEntry{}
)

// Empty reports whether r has no active ignore rules.
func (r *Rules) Empty() bool {
	return r == nil || len(r.rules) == 0
}

// Parse compiles .antigravityignore text into an immutable Rules matcher.
func Parse(content string) *Rules {
	return parseContent(content, runtime.GOOS == "windows")
}

func parseContent(content string, caseInsensitive bool) *Rules {
	if content == "" {
		return &Rules{caseInsensitive: caseInsensitive}
	}
	content = strings.TrimPrefix(content, "\ufeff")
	lines := splitLines(content)
	var parsed []rule
	for _, line := range lines {
		if r, ok := parseRuleLine(line, caseInsensitive); ok {
			parsed = append(parsed, r)
		}
	}
	return &Rules{
		rules:           parsed,
		caseInsensitive: caseInsensitive,
	}
}

// HasRules reports whether dir contains a readable .antigravityignore within
// MaxBytes that defines at least one active rule.
func HasRules(dir string) bool {
	if strings.TrimSpace(dir) == "" {
		return false
	}
	return !Load(dir).Empty()
}

// Load reads and merges <dir>/.antigravityignore across non-empty dirs in order.
// Missing, unreadable, non-regular, or > MaxBytes files fail open.
func Load(dirs ...string) *Rules {
	caseInsensitive := runtime.GOOS == "windows"
	if len(dirs) == 0 {
		return &Rules{caseInsensitive: caseInsensitive}
	}
	var loaded []*Rules
	seen := map[string]bool{}
	for _, dir := range dirs {
		dir = strings.TrimSpace(dir)
		if dir == "" {
			continue
		}
		absDir, err := filepath.Abs(dir)
		if err != nil {
			absDir = filepath.Clean(dir)
		}
		ignorePath := filepath.Join(absDir, FileName)
		if seen[ignorePath] {
			continue
		}
		seen[ignorePath] = true
		if r := loadSingle(ignorePath, caseInsensitive); !r.Empty() {
			loaded = append(loaded, r)
		}
	}
	switch len(loaded) {
	case 0:
		return &Rules{caseInsensitive: caseInsensitive}
	case 1:
		return loaded[0]
	default:
		var total int
		for _, r := range loaded {
			total += len(r.rules)
		}
		merged := make([]rule, 0, total)
		for _, r := range loaded {
			merged = append(merged, r.rules...)
		}
		return &Rules{
			rules:           merged,
			caseInsensitive: caseInsensitive,
		}
	}
}

func loadSingle(ignorePath string, caseInsensitive bool) *Rules {
	st, err := os.Stat(ignorePath)
	if err != nil || !st.Mode().IsRegular() || st.Size() <= 0 || st.Size() > MaxBytes {
		evictCache(ignorePath)
		return &Rules{caseInsensitive: caseInsensitive}
	}
	mtimeNano := st.ModTime().UnixNano()
	size := st.Size()

	cacheMu.Lock()
	if ent, ok := cacheMap[ignorePath]; ok && ent.mtimeNano == mtimeNano && ent.size == size && ent.rules.caseInsensitive == caseInsensitive {
		cacheMu.Unlock()
		return ent.rules
	}
	cacheMu.Unlock()

	raw, err := os.ReadFile(ignorePath)
	if err != nil || len(raw) == 0 || len(raw) > MaxBytes {
		evictCache(ignorePath)
		return &Rules{caseInsensitive: caseInsensitive}
	}
	compiled := parseContent(string(raw), caseInsensitive)

	cacheMu.Lock()
	if _, exists := cacheMap[ignorePath]; !exists {
		if len(cacheOrder) >= maxCacheEntries {
			oldest := cacheOrder[0]
			cacheOrder = cacheOrder[1:]
			delete(cacheMap, oldest)
		}
		cacheOrder = append(cacheOrder, ignorePath)
	}
	cacheMap[ignorePath] = cacheEntry{
		mtimeNano: mtimeNano,
		size:      size,
		rules:     compiled,
	}
	cacheMu.Unlock()
	return compiled
}

func evictCache(ignorePath string) {
	cacheMu.Lock()
	defer cacheMu.Unlock()
	if _, ok := cacheMap[ignorePath]; !ok {
		return
	}
	delete(cacheMap, ignorePath)
	for i, k := range cacheOrder {
		if k == ignorePath {
			cacheOrder = append(cacheOrder[:i], cacheOrder[i+1:]...)
			break
		}
	}
}

// Ignored reports whether relPath (relative to workspace root) is ignored.
// If an ancestor directory is ignored and not un-ignored at that directory
// level, negated child rules inside that directory remain ignored.
func (r *Rules) Ignored(relPath string, isDir bool) bool {
	if r == nil || len(r.rules) == 0 || relPath == "" {
		return false
	}
	posix := strings.ReplaceAll(relPath, `\`, "/")
	effectiveIsDir := isDir || strings.HasSuffix(posix, "/")

	for strings.HasPrefix(posix, "./") {
		posix = posix[2:]
	}
	posix = strings.TrimLeft(posix, "/")
	posix = strings.TrimRight(posix, "/")
	if posix == "" || posix == "." {
		return false
	}

	rawSegs := strings.Split(posix, "/")
	segs := make([]string, 0, len(rawSegs))
	for _, seg := range rawSegs {
		if seg == "" || seg == "." {
			continue
		}
		if seg == ".." {
			if len(segs) == 0 {
				return false
			}
			segs = segs[:len(segs)-1]
			continue
		}
		if r.caseInsensitive {
			seg = strings.ToLower(seg)
		}
		segs = append(segs, seg)
	}
	if len(segs) == 0 {
		return false
	}

	for depth := 1; depth <= len(segs); depth++ {
		isTarget := depth == len(segs)
		sliceIsDir := true
		if isTarget {
			sliceIsDir = effectiveIsDir
		}
		prefixSegs := segs[:depth]
		matchedIgnored := false
		for i := range r.rules {
			if ruleMatchesCandidate(&r.rules[i], prefixSegs, sliceIsDir) {
				matchedIgnored = !r.rules[i].negated
			}
		}
		if matchedIgnored {
			return true
		}
	}
	return false
}

func splitLines(s string) []string {
	var lines []string
	start := 0
	for i := 0; i < len(s); i++ {
		switch s[i] {
		case '\r':
			lines = append(lines, s[start:i])
			if i+1 < len(s) && s[i+1] == '\n' {
				i++
			}
			start = i + 1
		case '\n':
			lines = append(lines, s[start:i])
			start = i + 1
		}
	}
	lines = append(lines, s[start:])
	return lines
}

func trimUnescapedTrailingSpace(line string) string {
	end := len(line)
	for end > 0 && (line[end-1] == ' ' || line[end-1] == '\t') {
		backslashes := 0
		for k := end - 2; k >= 0 && line[k] == '\\'; k-- {
			backslashes++
		}
		if backslashes%2 == 1 {
			break
		}
		end--
	}
	return line[:end]
}

func parseRuleLine(rawLine string, caseInsensitive bool) (rule, bool) {
	trimmed := trimUnescapedTrailingSpace(rawLine)
	if trimmed == "" || trimmed[0] == '#' {
		return rule{}, false
	}

	body := trimmed
	negated := false
	if body[0] == '!' {
		negated = true
		body = body[1:]
	}
	if body == "" {
		return rule{}, false
	}

	dirOnly := false
	for len(body) > 1 && body[len(body)-1] == '/' {
		backslashes := 0
		for k := len(body) - 2; k >= 0 && body[k] == '\\'; k-- {
			backslashes++
		}
		if backslashes%2 == 1 {
			break
		}
		dirOnly = true
		body = body[:len(body)-1]
	}
	if body == "/" {
		return rule{}, false
	}

	hasLeadingOrInternalSlash := strings.Contains(body, "/")
	body = strings.TrimLeft(body, "/")
	if body == "" {
		return rule{}, false
	}

	parts := strings.Split(body, "/")
	var collapsed []string
	for _, seg := range parts {
		if seg == "" {
			continue
		}
		if seg != "**" && caseInsensitive {
			seg = strings.ToLower(seg)
		}
		if seg == "**" && len(collapsed) > 0 && collapsed[len(collapsed)-1] == "**" {
			continue
		}
		collapsed = append(collapsed, seg)
	}
	if len(collapsed) == 0 {
		return rule{}, false
	}

	return rule{
		negated:  negated,
		dirOnly:  dirOnly,
		anchored: hasLeadingOrInternalSlash,
		segments: collapsed,
	}, true
}

func ruleMatchesCandidate(r *rule, candidateSegs []string, candidateIsDir bool) bool {
	if r.dirOnly && !candidateIsDir {
		return false
	}
	if !r.anchored && len(r.segments) == 1 {
		single := r.segments[0]
		if single == "**" {
			return true
		}
		return matchGlobSegment(single, candidateSegs[len(candidateSegs)-1])
	}
	return matchAnchoredSegments(r.segments, candidateSegs)
}

// matchGlobSegment performs linear-time single-segment glob matching supporting
// '*', '?', and '\x' escapes without regex backtracking.
func matchGlobSegment(patternSeg, textSeg string) bool {
	if patternSeg == "*" {
		return true
	}
	// Fast ASCII byte path when both strings are pure ASCII; rune slice otherwise
	// so '?' matches exactly one Unicode code point.
	if isASCII(patternSeg) && isASCII(textSeg) {
		return matchGlobASCII(patternSeg, textSeg)
	}
	return matchGlobRunes([]rune(patternSeg), []rune(textSeg))
}

func isASCII(s string) bool {
	for i := 0; i < len(s); i++ {
		if s[i] >= utf8.RuneSelf {
			return false
		}
	}
	return true
}

func matchGlobASCII(pat, text string) bool {
	p, t := 0, 0
	starP := -1
	matchT := 0
	pLen, tLen := len(pat), len(text)

	for t < tLen {
		if p < pLen && pat[p] == '\\' {
			var lit byte = '\\'
			step := 1
			if p+1 < pLen {
				lit = pat[p+1]
				step = 2
			}
			if lit == text[t] {
				p += step
				t++
				continue
			}
		} else if p < pLen && (pat[p] == '?' || pat[p] == text[t]) {
			p++
			t++
			continue
		} else if p < pLen && pat[p] == '*' {
			starP = p
			matchT = t
			p++
			continue
		}
		if starP != -1 {
			p = starP + 1
			matchT++
			t = matchT
		} else {
			return false
		}
	}

	for p < pLen && pat[p] == '*' {
		p++
	}
	return p == pLen
}

func matchGlobRunes(pat, text []rune) bool {
	p, t := 0, 0
	starP := -1
	matchT := 0
	pLen, tLen := len(pat), len(text)

	for t < tLen {
		if p < pLen && pat[p] == '\\' {
			lit := '\\'
			step := 1
			if p+1 < pLen {
				lit = pat[p+1]
				step = 2
			}
			if lit == text[t] {
				p += step
				t++
				continue
			}
		} else if p < pLen && (pat[p] == '?' || pat[p] == text[t]) {
			p++
			t++
			continue
		} else if p < pLen && pat[p] == '*' {
			starP = p
			matchT = t
			p++
			continue
		}
		if starP != -1 {
			p = starP + 1
			matchT++
			t = matchT
		} else {
			return false
		}
	}

	for p < pLen && pat[p] == '*' {
		p++
	}
	return p == pLen
}

// matchAnchoredSegments matches multi-segment patterns supporting '**' via linear DP.
func matchAnchoredSegments(patSegs, pathSegs []string) bool {
	m := len(pathSegs)
	dp := make([]bool, m+1)
	dp[0] = true

	for i, pSeg := range patSegs {
		if pSeg == "**" {
			// Trailing 'foo/**' matches everything inside 'foo/' (>= 1 child segment)
			// without locking 'foo' itself, preserving '!foo/keep' negation inside 'foo/'.
			if len(patSegs) > 1 && i == len(patSegs)-1 {
				nextDP := make([]bool, m+1)
				for j := 1; j <= m; j++ {
					if dp[j-1] || nextDP[j-1] {
						nextDP[j] = true
					}
				}
				dp = nextDP
			} else {
				for j := 1; j <= m; j++ {
					if dp[j-1] {
						dp[j] = true
					}
				}
			}
		} else {
			nextDP := make([]bool, m+1)
			for j := 1; j <= m; j++ {
				if dp[j-1] && matchGlobSegment(pSeg, pathSegs[j-1]) {
					nextDP[j] = true
				}
			}
			dp = nextDP
		}
	}

	return dp[m]
}
