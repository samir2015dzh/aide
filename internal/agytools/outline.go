package agytools

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"unicode/utf8"

	"github.com/samir2015dzh/aide/internal/agyignore"
)

const (
	maxOutlinePaths = 40
	maxOutlineFileB = 4 << 20
)

// QuickOutlineInput is the input payload for QuickOutline.
type QuickOutlineInput struct {
	Paths []string `json:"paths"`
}

// UnmarshalJSON accepts paths (or outlines/files aliases) as a JSON array or a
// JSON-encoded array string.
func (in *QuickOutlineInput) UnmarshalJSON(data []byte) error {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	var chosen json.RawMessage
	for _, k := range []string{"paths", "outlines", "files"} {
		if v, ok := raw[k]; ok && string(v) != "null" {
			chosen = v
			break
		}
	}
	if len(chosen) == 0 {
		in.Paths = nil
		return nil
	}
	trimmed := bytes.TrimSpace(chosen)
	if len(trimmed) > 0 && trimmed[0] == '"' {
		var s string
		if err := json.Unmarshal(trimmed, &s); err != nil {
			return err
		}
		st := strings.TrimSpace(s)
		if strings.HasPrefix(st, "[") {
			return json.Unmarshal([]byte(st), &in.Paths)
		}
		in.Paths = []string{st}
		return nil
	}
	return json.Unmarshal(trimmed, &in.Paths)
}

type outlineSymbol struct {
	kind      string
	signature string
	startLine int
	endLine   int
	depth     int
}

type outlineTarget struct {
	absPath        string
	relPath        string
	explicitIgnore string
}

// QuickOutline extracts lexical symbol outlines with 1-based [startLine-endLine]
// spans for 1..40 paths inside env.WorkDir within an 8800-byte water-filled budget.
func QuickOutline(ctx context.Context, env Env, in QuickOutlineInput) (string, error) {
	if len(in.Paths) == 0 {
		return "", errors.New("quick_outline: 'paths' must contain at least 1 path")
	}
	if len(in.Paths) > maxOutlinePaths {
		return "", fmt.Errorf("quick_outline: 'paths' supports at most %d paths per call (got %d)", maxOutlinePaths, len(in.Paths))
	}

	workRoot, err := resolveWorkRoot(env.WorkDir)
	if err != nil {
		return "", fmt.Errorf("quick_outline: %w", err)
	}
	ignoreRules := agyignore.Load(env.ProjectDir, workRoot)

	var targets []outlineTarget
	seenExplicit := map[string]bool{}

	for i, rawPath := range in.Paths {
		if strings.TrimSpace(rawPath) == "" {
			return "", fmt.Errorf("quick_outline: paths[%d] must be a non-empty string", i)
		}
		absPath, relPath, err := resolveContainedPath(workRoot, rawPath)
		if err != nil {
			return "", fmt.Errorf("quick_outline: %w", err)
		}
		st, statErr := os.Stat(absPath)
		if statErr != nil {
			targets = append(targets, outlineTarget{absPath: absPath, relPath: relPath})
			continue
		}
		if st.IsDir() {
			explicitDirIgnored := relPath != "" && relPath != "." && ignoreRules.Ignored(relPath, true)
			allowPrefix := ""
			if explicitDirIgnored {
				allowPrefix = relPath
				if !seenExplicit[relPath] {
					seenExplicit[relPath] = true
					if env.OnExplicitIgnore != nil {
						env.OnExplicitIgnore(relPath, "quick_outline")
					}
				}
			}
			rem := maxOutlinePaths - len(targets)
			if rem <= 0 {
				break
			}
			dirFiles := collectDirOutlineTargets(ctx, workRoot, absPath, ignoreRules, allowPrefix, rem)
			for idx, rel := range dirFiles {
				expNote := ""
				if explicitDirIgnored && idx == 0 {
					expNote = relPath
				}
				targets = append(targets, outlineTarget{
					absPath:        filepath.Join(workRoot, filepath.FromSlash(rel)),
					relPath:        rel,
					explicitIgnore: expNote,
				})
			}
			continue
		}

		exp := ""
		if relPath != "" && relPath != "." && ignoreRules.Ignored(relPath, false) {
			exp = relPath
			if !seenExplicit[relPath] {
				seenExplicit[relPath] = true
				if env.OnExplicitIgnore != nil {
					env.OnExplicitIgnore(relPath, "quick_outline")
				}
			}
		}
		targets = append(targets, outlineTarget{
			absPath:        absPath,
			relPath:        relPath,
			explicitIgnore: exp,
		})
		if len(targets) >= maxOutlinePaths {
			break
		}
	}

	if len(targets) == 0 {
		return "(no matching files to outline)", nil
	}

	sections := make([]string, len(targets))
	var wg sync.WaitGroup
	for idx, tgt := range targets {
		wg.Add(1)
		go func(i int, t outlineTarget) {
			defer wg.Done()
			if ctx.Err() != nil {
				sections[i] = fmt.Sprintf("## Outline: %s\n(canceled)", t.relPath)
				return
			}
			sections[i] = outlineSingleFile(t)
		}(idx, tgt)
	}
	wg.Wait()

	return fitSectionsWithSlim(sections, env.SpillDir, "quick_outline"), nil
}

func collectDirOutlineTargets(
	ctx context.Context,
	workRoot, dirAbs string,
	ignoreRules *agyignore.Rules,
	explicitAllowPrefix string,
	limit int,
) []string {
	var out []string
	errCap := errors.New("cap")
	_ = filepath.WalkDir(dirAbs, func(cur string, d fs.DirEntry, walkErr error) error {
		if walkErr != nil || ctx.Err() != nil {
			return ctx.Err()
		}
		if d.Type()&os.ModeSymlink != 0 {
			if d.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		rel, err := filepath.Rel(workRoot, cur)
		if err != nil || rel == "." {
			return nil
		}
		relPosix := filepath.ToSlash(rel)
		if d.IsDir() {
			name := d.Name()
			if name == ".git" || name == ".hg" || name == ".svn" {
				return filepath.SkipDir
			}
			if !isUnderAllowedExplicitPrefix(relPosix, explicitAllowPrefix) {
				if defaultNoisyDirs[name] || ignoreRules.Ignored(relPosix, true) {
					return filepath.SkipDir
				}
			}
			return nil
		}
		if !d.Type().IsRegular() {
			return nil
		}
		if !isUnderAllowedExplicitPrefix(relPosix, explicitAllowPrefix) && ignoreRules.Ignored(relPosix, false) {
			return nil
		}
		out = append(out, relPosix)
		if len(out) >= limit {
			return errCap
		}
		return nil
	})
	slices.Sort(out)
	return out
}

func outlineSingleFile(t outlineTarget) string {
	trace := ""
	if t.explicitIgnore != "" {
		trace = fmt.Sprintf("[.antigravityignore explicit access: %s]\n", t.explicitIgnore)
	}
	st, err := os.Lstat(t.absPath)
	if err != nil {
		return fmt.Sprintf("## Outline: %s\n%sERROR: %v", t.relPath, trace, err)
	}
	if st.Mode()&os.ModeSymlink != 0 || !st.Mode().IsRegular() {
		return fmt.Sprintf("## Outline: %s\n%sERROR: not a regular file", t.relPath, trace)
	}
	if st.Size() > maxOutlineFileB {
		return fmt.Sprintf("## Outline: %s\n%sERROR: file exceeds %d bytes", t.relPath, trace, maxOutlineFileB)
	}
	data, err := os.ReadFile(t.absPath)
	if err != nil {
		return fmt.Sprintf("## Outline: %s\n%sERROR: %v", t.relPath, trace, err)
	}
	if enc := detectUTF16BOM(data); enc != "" {
		return fmt.Sprintf("## Outline: %s\n%sERROR: %s file not supported", t.relPath, trace, enc)
	}
	if isBinaryBytes(data) || !utf8.Valid(data) {
		return fmt.Sprintf("## Outline: %s\n%sERROR: binary or non-UTF-8 file", t.relPath, trace)
	}

	content := strings.TrimPrefix(string(data), "\ufeff")
	content = strings.ReplaceAll(content, "\r\n", "\n")
	lines := strings.Split(content, "\n")
	if len(lines) > 1 && lines[len(lines)-1] == "" {
		lines = lines[:len(lines)-1]
	}

	symbols := extractOutlineSymbols(t.relPath, lines)
	header := fmt.Sprintf("## Outline: %s (%d lines)", t.relPath, len(lines))
	if len(symbols) == 0 {
		return fmt.Sprintf("%s\n%s(no top-level symbols detected)", header, trace)
	}

	var rows []string
	for _, sym := range symbols {
		indent := strings.Repeat("  ", min(3, sym.depth+1))
		rows = append(rows, fmt.Sprintf("%s[%d-%d] %s %s", indent, sym.startLine, sym.endLine, sym.kind, sym.signature))
	}
	return fmt.Sprintf("%s\n%s%s", header, trace, strings.Join(rows, "\n"))
}

func extractOutlineSymbols(relPath string, lines []string) []outlineSymbol {
	ext := strings.ToLower(filepath.Ext(relPath))
	base := strings.ToLower(filepath.Base(relPath))
	switch ext {
	case ".go":
		return extractGoOutline(lines)
	case ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs":
		return extractTSJSOutline(lines)
	case ".py", ".pyi":
		return extractPythonOutline(lines)
	case ".rs":
		return extractRustOutline(lines)
	case ".kt", ".kts", ".java", ".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hh", ".hxx", ".cs", ".swift", ".dart":
		return extractCLikeOutline(lines)
	case ".md", ".mdx", ".markdown":
		return extractMarkdownOutline(lines)
	case ".json", ".jsonc":
		return extractJSONOutline(lines)
	case ".yaml", ".yml":
		return extractYAMLOutline(lines)
	case ".sh", ".bash", ".zsh":
		return extractShellOutline(lines)
	default:
		if strings.HasSuffix(base, "rc") || base == "bashrc" || base == "zshrc" {
			return extractShellOutline(lines)
		}
		return extractCLikeOutline(lines)
	}
}

// --- Lexical brace scanner (ported from agy-dart/context/lib/code-outline.js) ---

type braceScanState struct {
	inBlockComment bool
	inBacktick     bool
	parenDepth     int
}

type braceLineScan struct {
	open         int
	close        int
	openParen    int
	closeParen   int
	endsWithSemi bool
	lastCodeChar byte
}

func scanBracesOnLine(line string, st *braceScanState, lang string, ignoreBracesInParensBeforeOpen, seenOpen bool) braceLineScan {
	var res braceLineScan
	inSingle := false
	inDouble := false
	escaped := false

	for i := 0; i < len(line); i++ {
		ch := line[i]
		var next byte
		if i+1 < len(line) {
			next = line[i+1]
		}

		if st.inBlockComment {
			if ch == '*' && next == '/' {
				st.inBlockComment = false
				i++
			}
			continue
		}
		if escaped {
			escaped = false
			continue
		}
		if st.inBacktick {
			if ch == '\\' && lang != "go" {
				escaped = true
			} else if ch == '`' {
				st.inBacktick = false
				res.lastCodeChar = '`'
			}
			continue
		}
		if inSingle {
			if ch == '\\' {
				escaped = true
			} else if ch == '\'' {
				inSingle = false
				res.lastCodeChar = '\''
			}
			continue
		}
		if inDouble {
			if ch == '\\' {
				escaped = true
			} else if ch == '"' {
				inDouble = false
				res.lastCodeChar = '"'
			}
			continue
		}

		if lang == "shell" && ch == '#' && (i == 0 || line[i-1] == ' ' || line[i-1] == '\t' || line[i-1] == ';') {
			break
		}
		if lang != "shell" && lang != "json" && ch == '/' && next == '/' {
			break
		}
		if lang != "shell" && lang != "json" && ch == '/' && next == '*' {
			st.inBlockComment = true
			i++
			continue
		}

		if ch == '\'' && lang != "json" {
			if lang == "rust" {
				// Rust lifetimes ('a, 'static) do not open char literals.
				if next == '\\' || (i+2 < len(line) && line[i+2] == '\'') {
					inSingle = true
				}
				continue
			}
			inSingle = true
			continue
		}
		if ch == '"' {
			inDouble = true
			continue
		}
		if ch == '`' && (lang == "go" || lang == "js" || lang == "c") {
			st.inBacktick = true
			continue
		}

		switch ch {
		case '{':
			if !(ignoreBracesInParensBeforeOpen && !seenOpen && st.parenDepth > 0) {
				res.open++
				seenOpen = true
			}
			res.lastCodeChar = '{'
		case '}':
			if !(ignoreBracesInParensBeforeOpen && !seenOpen && st.parenDepth > 0) {
				res.close++
			}
			res.lastCodeChar = '}'
		case '(':
			res.openParen++
			st.parenDepth++
			res.lastCodeChar = '('
		case ')':
			res.closeParen++
			if st.parenDepth > 0 {
				st.parenDepth--
			}
			res.lastCodeChar = ')'
		default:
			if ch != ' ' && ch != '\t' && ch != '\r' {
				res.lastCodeChar = ch
			}
		}
	}
	res.endsWithSemi = res.lastCodeChar == ';'
	return res
}

func findBraceBlockEnd(lines []string, startIdx int, lang string) int {
	depth := 0
	seenOpen := false
	st := &braceScanState{}
	maxScan := min(len(lines), startIdx+2000)

	for i := startIdx; i < maxScan; i++ {
		sc := scanBracesOnLine(lines[i], st, lang, lang == "js" || lang == "go", seenOpen)
		if sc.open > 0 {
			seenOpen = true
		}
		depth += sc.open - sc.close
		if seenOpen && depth <= 0 {
			if lang == "js" && sc.lastCodeChar == '>' && i <= startIdx+12 {
				seenOpen = false
				depth = 0
				continue
			}
			return i + 1
		}
		if !seenOpen && st.parenDepth <= 0 && sc.endsWithSemi {
			return i + 1
		}
		if !seenOpen && i > startIdx+40 {
			return startIdx + 1
		}
	}
	if seenOpen {
		return maxScan
	}
	return startIdx + 1
}

func cleanSignatureHeader(line string) string {
	s := strings.TrimSpace(line)
	if idx := strings.Index(s, "//"); idx > 0 {
		s = strings.TrimSpace(s[:idx])
	}
	s = strings.TrimRight(s, "{; ")
	s = strings.Join(strings.Fields(s), " ")
	if len(s) > 120 {
		s = sliceUTF8Head(s, 117) + "..."
	}
	return s
}

// --- Language extractors ---

var (
	goFuncRE = regexp.MustCompile(`^func\s+(?:\(([^)]+)\)\s+)?([A-Za-z_]\w*)\s*(.*)`)
	goTypeRE = regexp.MustCompile(`^type\s+([A-Za-z_]\w*)\s+(struct|interface)\b`)
	goAliasR = regexp.MustCompile(`^type\s+([A-Za-z_]\w*)\b`)
)

func extractGoOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	st := &braceScanState{}
	for i, line := range lines {
		wasComment := st.inBlockComment || st.inBacktick
		scanBracesOnLine(line, st, "go", false, false)
		if wasComment {
			continue
		}
		if m := goFuncRE.FindStringSubmatch(line); m != nil {
			recv := strings.TrimSpace(m[1])
			kind := "func"
			if recv != "" {
				kind = "method"
			}
			sig := cleanSignatureHeader(strings.TrimPrefix(strings.TrimSpace(line), "func "))
			out = append(out, outlineSymbol{
				kind:      kind,
				signature: sig,
				startLine: i + 1,
				endLine:   findBraceBlockEnd(lines, i, "go"),
			})
			continue
		}
		if m := goTypeRE.FindStringSubmatch(line); m != nil {
			out = append(out, outlineSymbol{
				kind:      m[2],
				signature: m[1],
				startLine: i + 1,
				endLine:   findBraceBlockEnd(lines, i, "go"),
			})
			continue
		}
		if m := goAliasR.FindStringSubmatch(line); m != nil {
			out = append(out, outlineSymbol{
				kind:      "type",
				signature: cleanSignatureHeader(strings.TrimPrefix(strings.TrimSpace(line), "type ")),
				startLine: i + 1,
				endLine:   i + 1,
			})
		}
	}
	return out
}

var (
	tsClassRE     = regexp.MustCompile(`^(?:export\s+(?:default\s+)?)?(?:declare\s+)?(?:abstract\s+)?class\s+([A-Za-z_$][\w$]*)`)
	tsInterfaceRE = regexp.MustCompile(`^(?:export\s+)?(?:declare\s+)?interface\s+([A-Za-z_$][\w$]*)`)
	tsTypeRE      = regexp.MustCompile(`^(?:export\s+)?(?:declare\s+)?type\s+([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*=`)
	tsEnumRE      = regexp.MustCompile(`^(?:export\s+)?(?:declare\s+)?(?:const\s+)?enum\s+([A-Za-z_$][\w$]*)`)
	tsFuncRE      = regexp.MustCompile(`^(?:export\s+(?:default\s+)?)?(?:declare\s+)?(?:async\s+)?function\*?\s+([A-Za-z_$][\w$]*)`)
	tsArrowRE     = regexp.MustCompile(`^(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*(?::[^=]+)?=\s*(?:async\s+)?(?:function\b|\([^)]*\)\s*(?::[^=]+)?=>|[A-Za-z_$][\w$]*\s*=>)`)
	tsMethodRE    = regexp.MustCompile(`^([ \t]{1,6})(?:(?:public|private|protected|static|readonly|override|abstract|async|get|set)\s+)*([A-Za-z_$][\w$]*)\s*(?:<[^>]*>)?\s*\(`)
)

var jsControlKeywords = map[string]bool{
	"if": true, "for": true, "while": true, "switch": true, "catch": true,
	"else": true, "try": true, "return": true, "new": true, "throw": true,
	"await": true, "super": true, "typeof": true, "delete": true,
}

func extractTSJSOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	st := &braceScanState{}
	classEnd := -1
	classIndent := -1

	for i, line := range lines {
		wasIn := st.inBlockComment || st.inBacktick
		scanBracesOnLine(line, st, "js", false, false)
		if wasIn {
			continue
		}
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "/*") || strings.HasPrefix(trimmed, "*") {
			continue
		}

		if line[0] != ' ' && line[0] != '\t' {
			switch {
			case tsClassRE.MatchString(line):
				end := findBraceBlockEnd(lines, i, "js")
				classEnd = end
				classIndent = -1
				out = append(out, outlineSymbol{kind: "class", signature: cleanSignatureHeader(line), startLine: i + 1, endLine: end})
				continue
			case tsInterfaceRE.MatchString(line):
				out = append(out, outlineSymbol{kind: "interface", signature: cleanSignatureHeader(line), startLine: i + 1, endLine: findBraceBlockEnd(lines, i, "js")})
				continue
			case tsTypeRE.MatchString(line):
				end := i + 1
				if strings.Contains(line, "{") {
					end = findBraceBlockEnd(lines, i, "js")
				}
				out = append(out, outlineSymbol{kind: "type", signature: cleanSignatureHeader(line), startLine: i + 1, endLine: end})
				continue
			case tsEnumRE.MatchString(line):
				out = append(out, outlineSymbol{kind: "enum", signature: cleanSignatureHeader(line), startLine: i + 1, endLine: findBraceBlockEnd(lines, i, "js")})
				continue
			case tsFuncRE.MatchString(line):
				out = append(out, outlineSymbol{kind: "function", signature: cleanSignatureHeader(line), startLine: i + 1, endLine: findBraceBlockEnd(lines, i, "js")})
				continue
			case tsArrowRE.MatchString(line):
				m := tsArrowRE.FindStringSubmatch(line)
				out = append(out, outlineSymbol{kind: "function", signature: m[1], startLine: i + 1, endLine: findBraceBlockEnd(lines, i, "js")})
				continue
			}
		}

		if i+1 <= classEnd {
			if m := tsMethodRE.FindStringSubmatch(line); m != nil && !jsControlKeywords[m[2]] {
				indent := len(strings.ReplaceAll(m[1], "\t", "  "))
				if classIndent < 0 {
					classIndent = indent
				}
				if indent == classIndent && hasBraceSoon(lines, i, 8) {
					out = append(out, outlineSymbol{
						kind:      "method",
						signature: cleanSignatureHeader(line),
						startLine: i + 1,
						endLine:   findBraceBlockEnd(lines, i, "js"),
						depth:     1,
					})
				}
			}
		}
	}
	return out
}

func hasBraceSoon(lines []string, startIdx, lookahead int) bool {
	end := min(len(lines), startIdx+lookahead)
	for i := startIdx; i < end; i++ {
		if strings.Contains(lines[i], "{") {
			return true
		}
		if strings.HasSuffix(strings.TrimSpace(lines[i]), ";") {
			return false
		}
	}
	return false
}

var pySymRE = regexp.MustCompile(`^([ \t]*)(async\s+def|def|class)\s+([A-Za-z_]\w*.*)`)

func extractPythonOutline(lines []string) []outlineSymbol {
	inTriple := make([]bool, len(lines))
	activeQuote := ""
	for i, line := range lines {
		inTriple[i] = activeQuote != ""
		for j := 0; j < len(line); {
			if activeQuote != "" {
				if line[j] == '\\' {
					j += 2
					continue
				}
				if strings.HasPrefix(line[j:], activeQuote) {
					activeQuote = ""
					j += 3
					continue
				}
				j++
			} else {
				if line[j] == '#' {
					break
				}
				if strings.HasPrefix(line[j:], `"""`) {
					activeQuote = `"""`
					j += 3
					continue
				}
				if strings.HasPrefix(line[j:], `'''`) {
					activeQuote = `'''`
					j += 3
					continue
				}
				if line[j] == '"' || line[j] == '\'' {
					q := line[j]
					j++
					for j < len(line) && line[j] != q {
						if line[j] == '\\' {
							j += 2
						} else {
							j++
						}
					}
					j++
					continue
				}
				j++
			}
		}
	}

	type rawPy struct {
		indent int
		kind   string
		sig    string
		idx    int
	}
	var raw []rawPy
	for i, line := range lines {
		if inTriple[i] {
			continue
		}
		m := pySymRE.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		indent := len(strings.ReplaceAll(m[1], "\t", "    "))
		kind := "function"
		if m[2] == "class" {
			kind = "class"
		} else if indent > 0 {
			kind = "method"
		}
		sig := strings.TrimSuffix(strings.TrimSpace(m[3]), ":")
		if idx := strings.Index(sig, "#"); idx > 0 {
			sig = strings.TrimSpace(sig[:idx])
		}
		sig = strings.TrimSuffix(sig, ":")
		if len(sig) > 110 {
			sig = sliceUTF8Head(sig, 107) + "..."
		}
		raw = append(raw, rawPy{indent: indent, kind: kind, sig: sig, idx: i})
	}

	var out []outlineSymbol
	for _, item := range raw {
		headerEnd := item.idx
		parenBal := 0
		for h := item.idx; h < min(len(lines), item.idx+30); h++ {
			parenBal += strings.Count(lines[h], "(") - strings.Count(lines[h], ")")
			headerEnd = h
			if parenBal <= 0 {
				break
			}
		}
		endIdx := len(lines) - 1
		for j := headerEnd + 1; j < len(lines); j++ {
			if inTriple[j] {
				continue
			}
			trimmed := strings.TrimSpace(lines[j])
			if trimmed == "" || strings.HasPrefix(trimmed, "#") {
				continue
			}
			curIndent := countLeadingSpaces(lines[j])
			if curIndent <= item.indent {
				endIdx = j - 1
				break
			}
		}
		for endIdx > item.idx && strings.TrimSpace(lines[endIdx]) == "" {
			endIdx--
		}
		depth := 0
		if item.indent > 0 {
			depth = 1
		}
		out = append(out, outlineSymbol{
			kind:      item.kind,
			signature: item.sig,
			startLine: item.idx + 1,
			endLine:   endIdx + 1,
			depth:     depth,
		})
	}
	return out
}

func countLeadingSpaces(s string) int {
	n := 0
	for i := 0; i < len(s); i++ {
		switch s[i] {
		case ' ':
			n++
		case '\t':
			n += 4
		default:
			return n
		}
	}
	return n
}

var rustSymRE = regexp.MustCompile(`^([ \t]*)(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|unsafe|const|extern(?:\s+"[^"]*")?)\s+)*(fn|struct|enum|trait|impl|mod)\s+(.+)`)

func extractRustOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	st := &braceScanState{}
	for i, line := range lines {
		wasComment := st.inBlockComment
		scanBracesOnLine(line, st, "rust", false, false)
		if wasComment || len(line) > 2048 {
			continue
		}
		m := rustSymRE.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		indent := countLeadingSpaces(m[1])
		if indent > 4 {
			continue
		}
		depth := 0
		if indent > 0 {
			depth = 1
		}
		out = append(out, outlineSymbol{
			kind:      m[2],
			signature: cleanSignatureHeader(m[3]),
			startLine: i + 1,
			endLine:   findBraceBlockEnd(lines, i, "rust"),
			depth:     depth,
		})
	}
	return out
}

var (
	cTypeRE   = regexp.MustCompile(`^([ \t]{0,4})(?:(?:public|private|protected|internal|static|final|abstract|sealed|data|open|export|partial|base|mixin|value)\s+)*(class|interface|enum|struct|record|protocol|namespace|mixin|extension|object)\s+([A-Za-z_]\w*.*)`)
	cKwFuncRE = regexp.MustCompile(`^([ \t]{0,4})(?:@[A-Za-z_]\w*\s+)*(?:(?:public|private|protected|internal|static|final|override|virtual|inline|async|suspend|open|mutating|nonisolated)\s+)*(?:fun|func)\s+([A-Za-z_]\w*.*)`)
	cMethodRE = regexp.MustCompile(`^([ \t]{0,4})(?:(?:public|private|protected|internal|static|final|abstract|override|virtual|inline|constexpr|extern|async|synchronized|native|unsigned|signed|const|factory|late|covariant|external)\s+)*(?:[A-Za-z_~][\w:<>,?\[\]\s*&]*?\s+)([A-Za-z_~][\w.:]*)\s*(?:<[^{;()]{1,64}>)?\s*\([^;]*$`)
)

var cControlExcluded = map[string]bool{
	"if": true, "for": true, "while": true, "switch": true, "catch": true,
	"else": true, "return": true, "sizeof": true, "alignof": true, "decltype": true,
	"new": true, "delete": true, "throw": true, "typedef": true, "using": true, "case": true,
}

func extractCLikeOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	st := &braceScanState{}
	for i, line := range lines {
		wasComment := st.inBlockComment
		scanBracesOnLine(line, st, "c", false, false)
		if wasComment {
			continue
		}
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "/*") || strings.HasPrefix(trimmed, "*") || strings.HasPrefix(trimmed, "#") {
			continue
		}

		if m := cTypeRE.FindStringSubmatch(line); m != nil {
			depth := 0
			if len(m[1]) > 0 {
				depth = 1
			}
			out = append(out, outlineSymbol{
				kind:      m[2],
				signature: cleanSignatureHeader(m[3]),
				startLine: i + 1,
				endLine:   findBraceBlockEnd(lines, i, "c"),
				depth:     depth,
			})
			continue
		}
		if m := cKwFuncRE.FindStringSubmatch(line); m != nil {
			depth := 0
			kind := "function"
			if len(m[1]) > 0 {
				depth = 1
				kind = "method"
			}
			out = append(out, outlineSymbol{
				kind:      kind,
				signature: cleanSignatureHeader(m[2]),
				startLine: i + 1,
				endLine:   findBraceBlockEnd(lines, i, "c"),
				depth:     depth,
			})
			continue
		}
		if m := cMethodRE.FindStringSubmatch(line); m != nil && !cControlExcluded[m[2]] {
			if strings.Contains(trimmed, "=") && !strings.Contains(trimmed, "=>") {
				continue
			}
			hasBrace := hasBraceSoon(lines, i, 8)
			hasArrow := strings.Contains(trimmed, "=>")
			if hasBrace || hasArrow {
				depth := 0
				kind := "function"
				if len(m[1]) > 0 {
					depth = 1
					kind = "method"
				}
				end := i + 1
				if hasBrace {
					end = findBraceBlockEnd(lines, i, "c")
				}
				out = append(out, outlineSymbol{
					kind:      kind,
					signature: cleanSignatureHeader(trimmed),
					startLine: i + 1,
					endLine:   end,
					depth:     depth,
				})
			}
		}
	}
	return out
}

func extractMarkdownOutline(lines []string) []outlineSymbol {
	type mdHeading struct {
		level     int
		title     string
		startLine int
	}
	var raw []mdHeading
	inFence := false
	for i, line := range lines {
		trimmed := strings.TrimSpace(line)
		if strings.HasPrefix(trimmed, "```") || strings.HasPrefix(trimmed, "~~~") {
			inFence = !inFence
			continue
		}
		if inFence || !strings.HasPrefix(line, "#") {
			continue
		}
		lvl := 0
		for lvl < len(line) && lvl <= 5 && line[lvl] == '#' {
			lvl++
		}
		if lvl < 1 || lvl > 4 || lvl >= len(line) || (line[lvl] != ' ' && line[lvl] != '\t') {
			continue
		}
		title := strings.TrimSpace(strings.TrimRight(strings.TrimSpace(line[lvl+1:]), "#"))
		if title != "" {
			raw = append(raw, mdHeading{level: lvl, title: title, startLine: i + 1})
		}
	}
	out := make([]outlineSymbol, len(raw))
	for i, h := range raw {
		end := len(lines)
		for j := i + 1; j < len(raw); j++ {
			if raw[j].level <= h.level {
				end = raw[j].startLine - 1
				break
			}
		}
		out[i] = outlineSymbol{
			kind:      fmt.Sprintf("h%d", h.level),
			signature: h.title,
			startLine: h.startLine,
			endLine:   max(h.startLine, end),
			depth:     h.level - 1,
		}
	}
	return out
}

var (
	jsonKeyRE = regexp.MustCompile(`^([ \t]+)"([^"]+)"\s*:`)
	yamlKeyRE = regexp.MustCompile(`^([A-Za-z0-9_.-]+|"[^"]+"|'[^']+')\s*:`)
	shellFnRE = regexp.MustCompile(`^(?:function\s+([A-Za-z_][\w-]*)\s*(?:\(\))?|([A-Za-z_][\w-]*)\s*\(\))\s*\{?`)
)

func extractJSONOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	keyIndent := ""
	for i, line := range lines {
		m := jsonKeyRE.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		if keyIndent == "" {
			keyIndent = m[1]
		}
		if m[1] == keyIndent {
			out = append(out, outlineSymbol{
				kind:      "key",
				signature: m[2],
				startLine: i + 1,
				endLine:   i + 1,
			})
		}
	}
	for i := range out {
		end := len(lines)
		if i+1 < len(out) {
			end = out[i+1].startLine - 1
		} else {
			for end > out[i].startLine && strings.TrimSpace(lines[end-1]) == "}" {
				end--
			}
		}
		out[i].endLine = max(out[i].startLine, end)
	}
	return out
}

func extractYAMLOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	for i, line := range lines {
		if strings.HasPrefix(strings.TrimSpace(line), "#") {
			continue
		}
		m := yamlKeyRE.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		name := strings.Trim(m[1], `"'`)
		out = append(out, outlineSymbol{
			kind:      "key",
			signature: name,
			startLine: i + 1,
			endLine:   i + 1,
		})
	}
	for i := range out {
		end := len(lines)
		if i+1 < len(out) {
			end = out[i+1].startLine - 1
		}
		for end > out[i].startLine && strings.TrimSpace(lines[end-1]) == "" {
			end--
		}
		out[i].endLine = max(out[i].startLine, end)
	}
	return out
}

func extractShellOutline(lines []string) []outlineSymbol {
	var out []outlineSymbol
	for i, line := range lines {
		m := shellFnRE.FindStringSubmatch(line)
		if m == nil {
			continue
		}
		name := m[1]
		if name == "" {
			name = m[2]
		}
		if name == "" {
			continue
		}
		if !strings.Contains(line, "{") && (i+1 >= len(lines) || !strings.HasPrefix(strings.TrimSpace(lines[i+1]), "{")) {
			continue
		}
		out = append(out, outlineSymbol{
			kind:      "function",
			signature: name + "()",
			startLine: i + 1,
			endLine:   findBraceBlockEnd(lines, i, "shell"),
		})
	}
	return out
}
