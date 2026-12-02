package agytools

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode"
	"unicode/utf8"

	"github.com/samir2015dzh/aide/internal/agyignore"
)

const (
	maxBatchQueries  = 20
	maxContextLines  = 10
	defaultCtxLines  = 1
	defaultMaxHits   = 30
	maxSearchHits    = 200
	maxWalkFiles     = 10000
	maxSearchFileB   = 4 << 20
	binaryProbeBytes = 8192
)

var defaultNoisyDirs = map[string]bool{
	"node_modules": true,
	".git":         true,
	".hg":          true,
	".svn":         true,
	"dist":         true,
	"build":        true,
	"target":       true,
	"coverage":     true,
	"__pycache__":  true,
	".venv":        true,
	".next":        true,
}

// SearchQuery defines a single query in BatchSearchInput.
type SearchQuery struct {
	Type          string `json:"type"`
	Pattern       string `json:"pattern"`
	Path          string `json:"path,omitempty"`
	Glob          string `json:"glob,omitempty"`
	CaseSensitive bool   `json:"case_sensitive,omitempty"`
	ContextLines  int    `json:"context_lines,omitempty"`
	MaxResults    int    `json:"max_results,omitempty"`
	OutputMode    string `json:"output_mode,omitempty"`

	contextLinesExplicit bool
}

// UnmarshalJSON accepts both snake_case and camelCase query fields while
// preserving explicit context_lines: 0 vs omitted (default 1).
func (q *SearchQuery) UnmarshalJSON(data []byte) error {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	getStr := func(keys ...string) (string, error) {
		for _, k := range keys {
			if v, ok := raw[k]; ok && string(v) != "null" {
				var s string
				if err := json.Unmarshal(v, &s); err != nil {
					return "", fmt.Errorf("field %q: %w", k, err)
				}
				return s, nil
			}
		}
		return "", nil
	}
	getBool := func(keys ...string) (bool, error) {
		for _, k := range keys {
			if v, ok := raw[k]; ok && string(v) != "null" {
				var b bool
				if err := json.Unmarshal(v, &b); err != nil {
					return false, fmt.Errorf("field %q: %w", k, err)
				}
				return b, nil
			}
		}
		return false, nil
	}
	getInt := func(keys ...string) (int, bool, error) {
		for _, k := range keys {
			if v, ok := raw[k]; ok && string(v) != "null" {
				var n int
				if err := json.Unmarshal(v, &n); err != nil {
					return 0, false, fmt.Errorf("field %q: %w", k, err)
				}
				return n, true, nil
			}
		}
		return 0, false, nil
	}

	var err error
	if q.Type, err = getStr("type"); err != nil {
		return err
	}
	if q.Pattern, err = getStr("pattern"); err != nil {
		return err
	}
	if q.Path, err = getStr("path"); err != nil {
		return err
	}
	if q.Glob, err = getStr("glob"); err != nil {
		return err
	}
	if q.OutputMode, err = getStr("output_mode", "outputMode"); err != nil {
		return err
	}
	if q.CaseSensitive, err = getBool("case_sensitive", "caseSensitive"); err != nil {
		return err
	}
	if ctxLines, ok, err := getInt("context_lines", "contextLines"); err != nil {
		return err
	} else if ok {
		q.ContextLines = ctxLines
		q.contextLinesExplicit = true
	}
	if maxRes, ok, err := getInt("max_results", "maxResults"); err != nil {
		return err
	} else if ok {
		q.MaxResults = maxRes
	}
	return nil
}

// BatchSearchInput is the input payload for BatchSearch.
type BatchSearchInput struct {
	Queries []SearchQuery `json:"queries"`
}

// UnmarshalJSON accepts queries as a JSON array or a JSON-encoded array string.
func (in *BatchSearchInput) UnmarshalJSON(data []byte) error {
	var raw struct {
		Queries json.RawMessage `json:"queries"`
	}
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	if len(raw.Queries) == 0 || string(raw.Queries) == "null" {
		in.Queries = nil
		return nil
	}
	trimmed := bytes.TrimSpace(raw.Queries)
	if len(trimmed) > 0 && trimmed[0] == '"' {
		var s string
		if err := json.Unmarshal(trimmed, &s); err != nil {
			return err
		}
		return json.Unmarshal([]byte(s), &in.Queries)
	}
	return json.Unmarshal(trimmed, &in.Queries)
}

type queryOutcome struct {
	section        string
	explicitIgnore string
	err            error
}

// BatchSearch executes 1..20 independent text, regex, glob, fuzzy, or read-only
// git queries concurrently inside env.WorkDir and returns water-filled output
// bounded to MaxInlineBytes.
func BatchSearch(ctx context.Context, env Env, in BatchSearchInput) (string, error) {
	if len(in.Queries) == 0 {
		return "", errors.New("batch_search: 'queries' must contain at least 1 query")
	}
	if len(in.Queries) > maxBatchQueries {
		return "", fmt.Errorf("batch_search: 'queries' supports at most %d queries per call (got %d)", maxBatchQueries, len(in.Queries))
	}
	workRoot, err := resolveWorkRoot(env.WorkDir)
	if err != nil {
		return "", fmt.Errorf("batch_search: %w", err)
	}
	ignoreRules := agyignore.Load(env.ProjectDir, workRoot)

	// Pre-validate query types, git safety, and workspace containment before spawning goroutines.
	for i, q := range in.Queries {
		qType := strings.ToLower(strings.TrimSpace(q.Type))
		if qType == "" {
			qType = "text"
			in.Queries[i].Type = "text"
		}
		switch qType {
		case "text", "regex", "glob", "fuzzy", "git":
		default:
			return "", fmt.Errorf("batch_search: query #%d has unsupported type %q (expected text, regex, glob, fuzzy, or git)", i+1, q.Type)
		}
		if strings.TrimSpace(q.Pattern) == "" && qType != "glob" {
			return "", fmt.Errorf("batch_search: query #%d pattern must be non-empty", i+1)
		}
		if q.OutputMode != "" {
			switch q.OutputMode {
			case "content", "files_with_matches", "count":
			default:
				return "", fmt.Errorf("batch_search: query #%d invalid output_mode %q", i+1, q.OutputMode)
			}
		}
		if strings.TrimSpace(q.Path) != "" {
			if _, _, err := resolveContainedPath(workRoot, q.Path); err != nil {
				return "", fmt.Errorf("batch_search: query #%d: %w", i+1, err)
			}
		}
		if qType == "git" {
			if _, err := validateReadonlyGitArgs(workRoot, q.Pattern); err != nil {
				return "", fmt.Errorf("batch_search: query #%d: %w", i+1, err)
			}
		}
	}

	outcomes := make([]queryOutcome, len(in.Queries))
	var wg sync.WaitGroup
	for idx, query := range in.Queries {
		wg.Add(1)
		go func(i int, q SearchQuery) {
			defer wg.Done()
			outcomes[i] = executeSingleQuery(ctx, workRoot, ignoreRules, i, q)
		}(idx, query)
	}
	wg.Wait()

	sections := make([]string, 0, len(outcomes))
	seenExplicit := map[string]bool{}
	for _, out := range outcomes {
		if out.err != nil {
			return "", out.err
		}
		if out.explicitIgnore != "" && !seenExplicit[out.explicitIgnore] {
			seenExplicit[out.explicitIgnore] = true
			if env.OnExplicitIgnore != nil {
				env.OnExplicitIgnore(out.explicitIgnore, "batch_search")
			}
		}
		sections = append(sections, out.section)
	}

	return fitSectionsWithSlim(sections, env.SpillDir, "batch_search"), nil
}

func executeSingleQuery(ctx context.Context, workRoot string, ignoreRules *agyignore.Rules, idx int, q SearchQuery) queryOutcome {
	qType := strings.ToLower(strings.TrimSpace(q.Type))
	maxRes := q.MaxResults
	if maxRes <= 0 {
		maxRes = defaultMaxHits
	} else if maxRes > maxSearchHits {
		maxRes = maxSearchHits
	}
	ctxLines := q.ContextLines
	if !q.contextLinesExplicit && ctxLines == 0 {
		ctxLines = defaultCtxLines
	}
	ctxLines = max(0, min(maxContextLines, ctxLines))
	mode := q.OutputMode
	if mode == "" {
		mode = "content"
	}

	header := fmt.Sprintf("### Query #%d [%s] %q", idx+1, qType, q.Pattern)
	if strings.TrimSpace(q.Path) != "" {
		header += fmt.Sprintf(" (path: %s)", strings.TrimSpace(q.Path))
	}

	searchAbs := workRoot
	relTarget := ""
	explicitIgnoredRel := ""
	explicitAllowPrefix := ""

	if strings.TrimSpace(q.Path) != "" {
		var err error
		searchAbs, relTarget, err = resolveContainedPath(workRoot, q.Path)
		if err != nil {
			return queryOutcome{err: err}
		}
		st, statErr := os.Stat(searchAbs)
		if statErr != nil {
			return queryOutcome{
				section: fmt.Sprintf("%s\n(path not found: %s)", header, relTarget),
			}
		}
		if relTarget != "" && relTarget != "." {
			if ignoreRules.Ignored(relTarget, st.IsDir()) {
				explicitIgnoredRel = relTarget
				explicitAllowPrefix = relTarget
			} else if isDefaultNoisyPath(relTarget) {
				explicitAllowPrefix = relTarget
			}
		}
	}

	tracePrefix := ""
	if explicitIgnoredRel != "" {
		tracePrefix = fmt.Sprintf("[.antigravityignore explicit access: %s]\n", explicitIgnoredRel)
	}

	if qType == "git" {
		gitOut, err := runReadonlyGitQuery(ctx, workRoot, searchAbs, q.Pattern)
		if err != nil {
			return queryOutcome{err: err}
		}
		return queryOutcome{
			section:        fmt.Sprintf("%s\n%s%s", header, tracePrefix, gitOut),
			explicitIgnore: explicitIgnoredRel,
		}
	}

	var globFilter *regexp.Regexp
	if strings.TrimSpace(q.Glob) != "" {
		re, err := compileGlobRegex(q.Glob)
		if err != nil {
			return queryOutcome{err: fmt.Errorf("batch_search: query #%d invalid glob %q: %w", idx+1, q.Glob, err)}
		}
		globFilter = re
	}

	files, walkTrunc, err := collectCandidateFiles(ctx, workRoot, searchAbs, ignoreRules, explicitAllowPrefix, globFilter)
	if err != nil {
		return queryOutcome{err: err}
	}

	switch qType {
	case "glob":
		pat := strings.TrimSpace(q.Pattern)
		if pat == "" {
			pat = "**/*"
		}
		re, err := compileGlobRegex(pat)
		if err != nil {
			return queryOutcome{err: fmt.Errorf("batch_search: query #%d invalid glob pattern %q: %w", idx+1, pat, err)}
		}
		var matched []string
		for _, rel := range files {
			matchCandidate := rel
			if relTarget != "" && relTarget != "." && strings.HasPrefix(rel, relTarget+"/") {
				// Match either workspace-relative or query.Path-relative POSIX path.
				if re.MatchString(strings.TrimPrefix(rel, relTarget+"/")) || re.MatchString(rel) {
					matched = append(matched, rel)
					continue
				}
			}
			if re.MatchString(matchCandidate) || (!strings.Contains(pat, "/") && re.MatchString(filepath.Base(rel))) {
				matched = append(matched, rel)
			}
		}
		return queryOutcome{
			section:        formatPathListOutcome(header, tracePrefix, matched, maxRes, mode, walkTrunc),
			explicitIgnore: explicitIgnoredRel,
		}

	case "fuzzy":
		scored := rankFuzzyPaths(q.Pattern, files, maxRes)
		matched := make([]string, len(scored.matches))
		for i, m := range scored.matches {
			matched[i] = m.path
		}
		body := formatFuzzyOutcome(header, tracePrefix, matched, scored.total, mode, walkTrunc)
		return queryOutcome{
			section:        body,
			explicitIgnore: explicitIgnoredRel,
		}

	case "text", "regex":
		var lineRE *regexp.Regexp
		if qType == "regex" {
			expr := q.Pattern
			if !q.CaseSensitive {
				expr = "(?i)" + expr
			}
			re, err := regexp.Compile(expr)
			if err != nil {
				return queryOutcome{err: fmt.Errorf("batch_search: query #%d invalid regex %q: %w", idx+1, q.Pattern, err)}
			}
			lineRE = re
		}
		sec := searchFilesContent(ctx, workRoot, files, q, lineRE, ctxLines, maxRes, mode, header, tracePrefix, walkTrunc)
		return queryOutcome{
			section:        sec,
			explicitIgnore: explicitIgnoredRel,
		}
	}

	return queryOutcome{section: header + "\n(no matches)"}
}

func formatPathListOutcome(header, tracePrefix string, matched []string, maxRes int, mode string, walkTrunc bool) string {
	total := len(matched)
	if mode == "count" {
		return fmt.Sprintf("%s\n%s%d matching file(s)", header, tracePrefix, total)
	}
	if total == 0 {
		return fmt.Sprintf("%s\n%s(no matching files)", header, tracePrefix)
	}
	shown := matched
	if len(shown) > maxRes {
		shown = shown[:maxRes]
	}
	var b strings.Builder
	b.WriteString(header)
	b.WriteByte('\n')
	b.WriteString(tracePrefix)
	b.WriteString(strings.Join(shown, "\n"))
	if total > len(shown) {
		fmt.Fprintf(&b, "\n... (%d of %d matching files shown)", len(shown), total)
	} else if walkTrunc {
		fmt.Fprintf(&b, "\n... (workspace scan capped at %d files)", maxWalkFiles)
	}
	return b.String()
}

func formatFuzzyOutcome(header, tracePrefix string, shown []string, total int, mode string, walkTrunc bool) string {
	if mode == "count" {
		return fmt.Sprintf("%s\n%s%d matching file(s)", header, tracePrefix, total)
	}
	if len(shown) == 0 {
		return fmt.Sprintf("%s\n%s(no fuzzy path matches)", header, tracePrefix)
	}
	var b strings.Builder
	b.WriteString(header)
	b.WriteByte('\n')
	b.WriteString(tracePrefix)
	b.WriteString(strings.Join(shown, "\n"))
	if total > len(shown) {
		fmt.Fprintf(&b, "\n... (%d of %d fuzzy matches shown)", len(shown), total)
	} else if walkTrunc {
		fmt.Fprintf(&b, "\n... (workspace scan capped at %d files)", maxWalkFiles)
	}
	return b.String()
}

func searchFilesContent(
	ctx context.Context,
	workRoot string,
	files []string,
	q SearchQuery,
	lineRE *regexp.Regexp,
	ctxLines int,
	maxRes int,
	mode string,
	header, tracePrefix string,
	walkTrunc bool,
) string {
	needle := q.Pattern
	needleLower := strings.ToLower(needle)

	var (
		blocks       []string
		matchedFiles []string
		totalHits    int
		shownHits    int
	)

	for _, rel := range files {
		if ctx.Err() != nil {
			break
		}
		abs := filepath.Join(workRoot, filepath.FromSlash(rel))
		data, ok := readSearchableFile(abs)
		if !ok {
			continue
		}
		lines := strings.Split(strings.ReplaceAll(string(data), "\r\n", "\n"), "\n")
		var hitIdxs []int
		for lnIdx, line := range lines {
			matched := false
			if lineRE != nil {
				matched = lineRE.MatchString(line)
			} else if q.CaseSensitive {
				matched = strings.Contains(line, needle)
			} else {
				matched = containsCaseInsensitive(line, needleLower)
			}
			if matched {
				hitIdxs = append(hitIdxs, lnIdx)
			}
		}
		if len(hitIdxs) == 0 {
			continue
		}
		totalHits += len(hitIdxs)
		matchedFiles = append(matchedFiles, fmt.Sprintf("%s (%d)", rel, len(hitIdxs)))

		if mode != "content" || shownHits >= maxRes {
			continue
		}

		// Render non-overlapping context windows up to remaining maxRes hits.
		var fileLines []string
		fileLines = append(fileLines, fmt.Sprintf("%s:", rel))
		lastPrinted := -2
		hitSet := make(map[int]bool, len(hitIdxs))
		for _, h := range hitIdxs {
			hitSet[h] = true
		}
		for _, h := range hitIdxs {
			if shownHits >= maxRes {
				break
			}
			shownHits++
			from := max(0, h-ctxLines)
			to := min(len(lines)-1, h+ctxLines)
			if lastPrinted >= 0 && from > lastPrinted+1 {
				fileLines = append(fileLines, "  --")
			}
			startLn := max(from, lastPrinted+1)
			for k := startLn; k <= to; k++ {
				sep := ':'
				if !hitSet[k] {
					sep = '-'
				}
				lineText := lines[k]
				if len(lineText) > 240 {
					lineText = sliceUTF8Head(lineText, 237) + "..."
				}
				fileLines = append(fileLines, fmt.Sprintf("  %d%c %s", k+1, sep, lineText))
				lastPrinted = k
			}
		}
		blocks = append(blocks, strings.Join(fileLines, "\n"))
	}

	switch mode {
	case "count":
		return fmt.Sprintf("%s\n%s%d match(es) across %d file(s)", header, tracePrefix, totalHits, len(matchedFiles))
	case "files_with_matches":
		if len(matchedFiles) == 0 {
			return fmt.Sprintf("%s\n%s(no matches)", header, tracePrefix)
		}
		shown := matchedFiles
		if len(shown) > maxRes {
			shown = shown[:maxRes]
		}
		out := header + "\n" + tracePrefix + strings.Join(shown, "\n")
		if len(matchedFiles) > len(shown) {
			out += fmt.Sprintf("\n... (%d of %d matching files shown; %d total matches)", len(shown), len(matchedFiles), totalHits)
		}
		return out
	default:
		if len(blocks) == 0 {
			return fmt.Sprintf("%s\n%s(no matches)", header, tracePrefix)
		}
		out := header + "\n" + tracePrefix + strings.Join(blocks, "\n")
		if totalHits > shownHits {
			out += fmt.Sprintf("\n... (%d of %d matches shown across %d files)", shownHits, totalHits, len(matchedFiles))
		} else if walkTrunc {
			out += fmt.Sprintf("\n... (workspace scan capped at %d files)", maxWalkFiles)
		}
		return out
	}
}

func containsCaseInsensitive(haystack, needleLower string) bool {
	if needleLower == "" {
		return true
	}
	// Fast ASCII scan avoiding allocations on non-matching lines.
	if isPureASCII(haystack) && isPureASCII(needleLower) {
		nLen := len(needleLower)
		if len(haystack) < nLen {
			return false
		}
		c0 := needleLower[0]
		maxStart := len(haystack) - nLen
		for i := 0; i <= maxStart; i++ {
			b := haystack[i]
			if b >= 'A' && b <= 'Z' {
				b += 'a' - 'A'
			}
			if b != c0 {
				continue
			}
			match := true
			for j := 1; j < nLen; j++ {
				hb := haystack[i+j]
				if hb >= 'A' && hb <= 'Z' {
					hb += 'a' - 'A'
				}
				if hb != needleLower[j] {
					match = false
					break
				}
			}
			if match {
				return true
			}
		}
		return false
	}
	return strings.Contains(strings.ToLower(haystack), needleLower)
}

func isPureASCII(s string) bool {
	for i := 0; i < len(s); i++ {
		if s[i] >= utf8.RuneSelf {
			return false
		}
	}
	return true
}

func readSearchableFile(absPath string) ([]byte, bool) {
	f, err := os.Open(absPath)
	if err != nil {
		return nil, false
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil || !st.Mode().IsRegular() || st.Size() > maxSearchFileB {
		return nil, false
	}
	if st.Size() == 0 {
		return nil, true
	}
	data, err := io.ReadAll(io.LimitReader(f, maxSearchFileB+1))
	if err != nil || len(data) > maxSearchFileB {
		return nil, false
	}
	if isBinaryBytes(data) || detectUTF16BOM(data) != "" {
		return nil, false
	}
	return data, true
}

// isBinaryBytes reports whether b contains a NUL byte or >10% control bytes
// within the first 8 KiB.
func isBinaryBytes(b []byte) bool {
	sample := b
	if len(sample) > binaryProbeBytes {
		sample = sample[:binaryProbeBytes]
	}
	if len(sample) == 0 {
		return false
	}
	ctrl := 0
	for _, c := range sample {
		if c == 0 {
			return true
		}
		if (c < 0x20 && c != '\t' && c != '\n' && c != '\r' && c != '\f') || c == 0x7f {
			ctrl++
		}
	}
	return ctrl*10 > len(sample)
}

func isDefaultNoisyPath(relPosix string) bool {
	for _, seg := range strings.Split(relPosix, "/") {
		if defaultNoisyDirs[seg] {
			return true
		}
	}
	return false
}

func isUnderAllowedExplicitPrefix(relPosix, allowPrefix string) bool {
	if allowPrefix == "" {
		return false
	}
	return relPosix == allowPrefix || strings.HasPrefix(relPosix, allowPrefix+"/")
}

func collectCandidateFiles(
	ctx context.Context,
	workRoot, startAbs string,
	ignoreRules *agyignore.Rules,
	explicitAllowPrefix string,
	globFilter *regexp.Regexp,
) ([]string, bool, error) {
	st, err := os.Lstat(startAbs)
	if err != nil {
		return nil, false, nil
	}
	if st.Mode()&os.ModeSymlink != 0 {
		return nil, false, nil
	}
	if st.Mode().IsRegular() {
		rel, err := filepath.Rel(workRoot, startAbs)
		if err != nil {
			return nil, false, err
		}
		relPosix := filepath.ToSlash(rel)
		if isGitInternalPath(relPosix) {
			return nil, false, nil
		}
		if !isUnderAllowedExplicitPrefix(relPosix, explicitAllowPrefix) && ignoreRules.Ignored(relPosix, false) {
			return nil, false, nil
		}
		if globFilter != nil && !globFilter.MatchString(relPosix) && !globFilter.MatchString(filepath.Base(relPosix)) {
			return nil, false, nil
		}
		return []string{relPosix}, false, nil
	}
	if !st.IsDir() {
		return nil, false, nil
	}

	var files []string
	truncated := false
	errStop := errors.New("walk_cap")

	walkErr := filepath.WalkDir(startAbs, func(cur string, d fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return nil
		}
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if d.Type()&os.ModeSymlink != 0 {
			if d.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		rel, err := filepath.Rel(workRoot, cur)
		if err != nil {
			return nil
		}
		relPosix := filepath.ToSlash(rel)
		if relPosix == "." {
			return nil
		}
		name := d.Name()
		if d.IsDir() {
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
		if globFilter != nil && !globFilter.MatchString(relPosix) && !globFilter.MatchString(name) {
			return nil
		}
		if len(files) >= maxWalkFiles {
			truncated = true
			return errStop
		}
		files = append(files, relPosix)
		return nil
	})
	if walkErr != nil && !errors.Is(walkErr, errStop) && !errors.Is(walkErr, context.Canceled) && !errors.Is(walkErr, context.DeadlineExceeded) {
		return nil, false, walkErr
	}
	slices.Sort(files)
	return files, truncated, nil
}

// --- Glob compilation (supports **, *, ?, {a,b}, [abc]) ---

func compileGlobRegex(pattern string) (*regexp.Regexp, error) {
	norm := strings.TrimSpace(strings.ReplaceAll(pattern, `\`, "/"))
	norm = strings.TrimPrefix(norm, "./")
	for strings.Contains(norm, "***") {
		norm = strings.ReplaceAll(norm, "***", "**")
	}
	for strings.Contains(norm, "**/**/") {
		norm = strings.ReplaceAll(norm, "**/**/", "**/")
	}
	body := compileGlobBody(norm)
	return regexp.Compile("^" + body + "$")
}

func compileGlobBody(norm string) string {
	var b strings.Builder
	for i := 0; i < len(norm); {
		ch := norm[i]
		switch ch {
		case '*':
			if i+1 < len(norm) && norm[i+1] == '*' {
				if i+2 < len(norm) && norm[i+2] == '/' {
					b.WriteString("(?:.*/)?")
					i += 3
				} else {
					b.WriteString(".*")
					i += 2
				}
			} else {
				b.WriteString("[^/]*")
				i++
			}
		case '?':
			b.WriteString("[^/]")
			i++
		case '[':
			closeIdx := findClosingBracket(norm, i)
			if closeIdx < 0 {
				b.WriteString(`\[`)
				i++
			} else {
				inner := norm[i+1 : closeIdx]
				neg := strings.HasPrefix(inner, "!") || strings.HasPrefix(inner, "^")
				if neg {
					inner = inner[1:]
				}
				inner = strings.ReplaceAll(inner, `\`, `\\`)
				if neg {
					b.WriteString("[^/" + inner + "]")
				} else {
					b.WriteString("[" + inner + "]")
				}
				i = closeIdx + 1
			}
		case '{':
			closeIdx := findClosingBrace(norm, i)
			if closeIdx < 0 {
				b.WriteString(`\{`)
				i++
			} else {
				parts := splitBraceAlts(norm[i+1 : closeIdx])
				sub := make([]string, len(parts))
				for k, p := range parts {
					sub[k] = compileGlobBody(p)
				}
				b.WriteString("(?:" + strings.Join(sub, "|") + ")")
				i = closeIdx + 1
			}
		default:
			if strings.ContainsRune(`.+^$()|\`, rune(ch)) {
				b.WriteByte('\\')
			}
			b.WriteByte(ch)
			i++
		}
	}
	return b.String()
}

func findClosingBracket(s string, openIdx int) int {
	i := openIdx + 1
	if i < len(s) && (s[i] == '!' || s[i] == '^') {
		i++
	}
	if i < len(s) && s[i] == ']' {
		i++
	}
	for ; i < len(s); i++ {
		if s[i] == ']' {
			return i
		}
	}
	return -1
}

func findClosingBrace(s string, openIdx int) int {
	depth := 0
	for i := openIdx; i < len(s); i++ {
		if s[i] == '[' {
			if c := findClosingBracket(s, i); c >= 0 {
				i = c
				continue
			}
		}
		switch s[i] {
		case '{':
			depth++
		case '}':
			depth--
			if depth == 0 {
				return i
			}
		}
	}
	return -1
}

func splitBraceAlts(inner string) []string {
	var parts []string
	depth := 0
	start := 0
	for i := 0; i < len(inner); i++ {
		if inner[i] == '[' {
			if c := findClosingBracket(inner, i); c >= 0 {
				i = c
				continue
			}
		}
		switch inner[i] {
		case '{':
			depth++
		case '}':
			depth--
		case ',':
			if depth == 0 {
				parts = append(parts, inner[start:i])
				start = i + 1
			}
		}
	}
	parts = append(parts, inner[start:])
	return parts
}

// --- Fuzzy path matcher (ported from agy-fast/src/utils/fuzzy-match.ts) ---

type fuzzyHit struct {
	path  string
	score int
}

type fuzzyRanked struct {
	matches []fuzzyHit
	total   int
}

func subsequenceCost(needle, haystack string) (int, bool) {
	if needle == "" {
		return 1 << 30, true
	}
	hRunes := []rune(strings.ToLower(haystack))
	nRunes := []rune(strings.ToLower(needle))
	if len(nRunes) > len(hRunes) {
		return 0, false
	}
	if idx := findContiguousRunes(hRunes, nRunes); idx >= 0 {
		if idx == 0 {
			return -100, true
		}
		return -60 + min(25, idx), true
	}
	cursor := 0
	first := -1
	last := -1
	for _, ch := range nRunes {
		for cursor < len(hRunes) && hRunes[cursor] != ch {
			cursor++
		}
		if cursor == len(hRunes) {
			return 0, false
		}
		if first < 0 {
			first = cursor
		}
		last = cursor
		cursor++
	}
	cost := max(0, last-first+1-len(nRunes))
	if first == 0 {
		cost -= 20
	}
	return cost, true
}

func findContiguousRunes(haystack, needle []rune) int {
	maxStart := len(haystack) - len(needle)
	for s := 0; s <= maxStart; s++ {
		ok := true
		for k := 0; k < len(needle); k++ {
			if haystack[s+k] != needle[k] {
				ok = false
				break
			}
		}
		if ok {
			return s
		}
	}
	return -1
}

func scoreSubsequence(query, target string) int {
	cost, ok := subsequenceCost(query, target)
	if !ok {
		return -1
	}
	return max(1, 1000-cost)
}

func fuzzyScorePath(query, candidatePosix string) int {
	trimmed := strings.TrimSpace(strings.ReplaceAll(query, `\`, "/"))
	if trimmed == "" {
		return -1
	}
	tokens := strings.Fields(trimmed)
	basename := candidatePosix
	if idx := strings.LastIndexByte(candidatePosix, '/'); idx >= 0 {
		basename = candidatePosix[idx+1:]
	}
	totalScore := 0
	for _, tok := range tokens {
		fullScore := scoreSubsequence(tok, candidatePosix)
		if fullScore < 0 {
			return -1
		}
		baseScore := -1
		if !strings.Contains(tok, "/") {
			baseScore = scoreSubsequence(tok, basename)
		}
		if baseScore >= 0 {
			totalScore += max(fullScore, baseScore+45)
		} else {
			totalScore += fullScore
		}
		if strings.EqualFold(basename, tok) {
			totalScore += 60
		}
	}
	return totalScore
}

func rankFuzzyPaths(query string, candidates []string, maxResults int) fuzzyRanked {
	var hits []fuzzyHit
	for _, c := range candidates {
		if sc := fuzzyScorePath(query, c); sc >= 0 {
			hits = append(hits, fuzzyHit{path: c, score: sc})
		}
	}
	slices.SortFunc(hits, func(a, b fuzzyHit) int {
		if a.score != b.score {
			return b.score - a.score
		}
		if len(a.path) != len(b.path) {
			return len(a.path) - len(b.path)
		}
		return strings.Compare(a.path, b.path)
	})
	total := len(hits)
	if len(hits) > maxResults {
		hits = hits[:maxResults]
	}
	return fuzzyRanked{matches: hits, total: total}
}

// --- Strict read-only Git validation & runner ---

var readonlyGitSubcommands = map[string]bool{
	"status":    true,
	"diff":      true,
	"log":       true,
	"show":      true,
	"branch":    true,
	"rev-parse": true,
	"ls-files":  true,
	"blame":     true,
	"shortlog":  true,
	"describe":  true,
	"tag":       true,
	"remote":    true,
}

var forbiddenGitFlags = map[string]bool{
	"-c":                      true,
	"--config":                true,
	"--config-env":            true,
	"--exec-path":             true,
	"--git-dir":               true,
	"--work-tree":             true,
	"--output":                true,
	"--ext-diff":              true,
	"--textconv":              true,
	"--exec":                  true,
	"--upload-pack":           true,
	"--no-index":              true,
	"--contents":              true,
	"--orderfile":             true,
	"-O":                      true,
	"--exclude-from":          true,
	"--exclude-per-directory": true,
	"--mailmap":               true,
	"--open-files-in-pager":   true,
}

var allowedBranchBoolFlags = map[string]bool{
	"--all":          true,
	"--remotes":      true,
	"--verbose":      true,
	"--list":         true,
	"--show-current": true,
	"--no-abbrev":    true,
	"--no-color":     true,
	"--ignore-case":  true,
	"--omit-empty":   true,
	"--no-column":    true,
	"--quiet":        true,
}

var allowedBranchValueFlags = map[string]bool{
	"--contains":    true,
	"--no-contains": true,
	"--points-at":   true,
	"--sort":        true,
	"--format":      true,
	"--merged":      true,
	"--no-merged":   true,
	"--abbrev":      true,
	"--color":       true,
	"--column":      true,
}

var allowedTagBoolFlags = map[string]bool{
	"--list":        true,
	"--no-color":    true,
	"--ignore-case": true,
	"--omit-empty":  true,
	"--no-column":   true,
}

var allowedTagValueFlags = map[string]bool{
	"--contains":    true,
	"--no-contains": true,
	"--points-at":   true,
	"--sort":        true,
	"--format":      true,
	"--merged":      true,
	"--no-merged":   true,
	"--color":       true,
	"--column":      true,
}

func containsShellMetachars(raw string) (rune, bool) {
	inSingle := false
	inDouble := false
	escaped := false
	for _, r := range raw {
		if r == '\n' || r == '\r' || r == 0 {
			return r, true
		}
		if escaped {
			escaped = false
			continue
		}
		if r == '\\' && !inSingle {
			escaped = true
			continue
		}
		if r == '\'' && !inDouble {
			inSingle = !inSingle
			continue
		}
		if r == '"' && !inSingle {
			inDouble = !inDouble
			continue
		}
		// Reject backticks and '$' even inside double quotes, and shell operators outside quotes.
		if r == '`' || r == '$' {
			return r, true
		}
		if !inSingle && !inDouble && (r == ';' || r == '|' || r == '&' || r == '<' || r == '>') {
			return r, true
		}
	}
	return 0, false
}

func tokenizeGitArgs(input string) ([]string, error) {
	if bad, ok := containsShellMetachars(input); ok {
		return nil, fmt.Errorf("shell metacharacter %q is not allowed in read-only git query", bad)
	}
	var tokens []string
	var cur strings.Builder
	var quote rune
	escaped := false

	for _, r := range input {
		if escaped {
			cur.WriteRune(r)
			escaped = false
			continue
		}
		if r == '\\' && quote != '\'' {
			escaped = true
			continue
		}
		if quote != 0 {
			if r == quote {
				quote = 0
			} else {
				cur.WriteRune(r)
			}
			continue
		}
		if r == '\'' || r == '"' {
			quote = r
			continue
		}
		if unicode.IsSpace(r) {
			if cur.Len() > 0 {
				tokens = append(tokens, cur.String())
				cur.Reset()
			}
			continue
		}
		cur.WriteRune(r)
	}
	if quote != 0 {
		return nil, errors.New("unterminated quote in git query")
	}
	if cur.Len() > 0 {
		tokens = append(tokens, cur.String())
	}
	return tokens, nil
}

func validateReadonlyGitArgs(workRoot, pattern string) ([]string, error) {
	tokens, err := tokenizeGitArgs(strings.TrimSpace(pattern))
	if err != nil {
		return nil, err
	}
	if len(tokens) > 0 && tokens[0] == "git" {
		tokens = tokens[1:]
	}
	if len(tokens) == 0 {
		return nil, errors.New("empty git query")
	}
	subcmd := tokens[0]
	if strings.HasPrefix(subcmd, "-") {
		return nil, fmt.Errorf("git query must start with a read-only subcommand (got %q)", subcmd)
	}
	if !readonlyGitSubcommands[subcmd] {
		return nil, fmt.Errorf("git subcommand %q is not allowed (read-only only)", subcmd)
	}

	rest := tokens[1:]
	afterDashDash := false
	for _, arg := range rest {
		if arg == "--" {
			afterDashDash = true
			continue
		}
		if !afterDashDash {
			flagName := arg
			if eq := strings.IndexByte(arg, '='); eq >= 0 {
				flagName = arg[:eq]
			}
			if forbiddenGitFlags[flagName] ||
				strings.HasPrefix(arg, "--output=") ||
				strings.HasPrefix(arg, "--contents=") ||
				strings.HasPrefix(arg, "--orderfile=") ||
				strings.HasPrefix(arg, "--exclude-from=") ||
				strings.HasPrefix(arg, "--open-files-in-pager=") ||
				strings.HasPrefix(flagName, "--ext-") ||
				strings.HasPrefix(flagName, "--textconv") ||
				strings.HasPrefix(arg, "-C") ||
				(strings.HasPrefix(arg, "-c") && len(arg) >= 2) ||
				(strings.HasPrefix(arg, "-O") && len(arg) >= 2) ||
				(subcmd == "ls-files" && (arg == "-X" || strings.HasPrefix(arg, "-X"))) {
				return nil, fmt.Errorf("flag %q is not allowed in read-only git query", arg)
			}
		}
	}

	switch subcmd {
	case "status":
		for _, arg := range rest {
			if arg == "--" {
				break
			}
			if strings.HasPrefix(arg, "--v") || arg == "-v" || arg == "-vv" {
				return nil, fmt.Errorf("flag %q is not allowed in read-only git status", arg)
			}
		}

	case "branch":
		hasList := false
		expectVal := false
		for _, arg := range rest {
			if expectVal {
				expectVal = false
				continue
			}
			if arg == "--" {
				if !hasList {
					return nil, errors.New("positional branch arguments require -l/--list in read-only mode")
				}
				break
			}
			if strings.HasPrefix(arg, "--") {
				flagName := arg
				hasEq := false
				if eq := strings.IndexByte(arg, '='); eq >= 0 {
					flagName = arg[:eq]
					hasEq = true
				}
				if allowedBranchBoolFlags[flagName] {
					if flagName == "--list" {
						hasList = true
					}
					continue
				}
				if allowedBranchValueFlags[flagName] {
					if flagName == "--contains" || flagName == "--no-contains" || flagName == "--points-at" || flagName == "--merged" || flagName == "--no-merged" {
						hasList = true
					}
					if !hasEq && flagName != "--abbrev" && flagName != "--color" && flagName != "--column" {
						expectVal = true
					}
					continue
				}
				return nil, fmt.Errorf("flag %q is not allowed in read-only git branch", arg)
			}
			if strings.HasPrefix(arg, "-") && len(arg) > 1 {
				for _, ch := range arg[1:] {
					if !strings.ContainsRune("arvlqi", ch) {
						return nil, fmt.Errorf("flag %q is not allowed in read-only git branch", arg)
					}
					if ch == 'l' {
						hasList = true
					}
				}
				continue
			}
			if !hasList {
				return nil, fmt.Errorf("positional branch argument %q requires -l/--list in read-only mode", arg)
			}
		}

	case "tag":
		hasList := false
		expectVal := false
		for _, arg := range rest {
			if expectVal {
				expectVal = false
				continue
			}
			if arg == "--" {
				if !hasList {
					return nil, errors.New("positional tag arguments require -l/--list in read-only mode")
				}
				break
			}
			if strings.HasPrefix(arg, "--") {
				flagName := arg
				hasEq := false
				if eq := strings.IndexByte(arg, '='); eq >= 0 {
					flagName = arg[:eq]
					hasEq = true
				}
				if allowedTagBoolFlags[flagName] {
					if flagName == "--list" {
						hasList = true
					}
					continue
				}
				if allowedTagValueFlags[flagName] {
					if flagName == "--contains" || flagName == "--no-contains" || flagName == "--points-at" || flagName == "--merged" || flagName == "--no-merged" {
						hasList = true
					}
					if !hasEq && flagName != "--color" && flagName != "--column" {
						expectVal = true
					}
					continue
				}
				return nil, fmt.Errorf("flag %q is not allowed in read-only git tag", arg)
			}
			if strings.HasPrefix(arg, "-") && len(arg) > 1 {
				for _, ch := range arg[1:] {
					if ch != 'l' && ch != 'i' {
						return nil, fmt.Errorf("flag %q is not allowed in read-only git tag", arg)
					}
					if ch == 'l' {
						hasList = true
					}
				}
				continue
			}
			if !hasList {
				return nil, fmt.Errorf("positional tag argument %q requires -l/--list in read-only mode", arg)
			}
		}

	case "remote":
		var rSub string
		hasNoQuery := false
		for _, arg := range rest {
			if rSub == "" {
				if arg == "-v" || arg == "--verbose" {
					continue
				}
				if strings.HasPrefix(arg, "-") {
					return nil, fmt.Errorf("flag %q is not allowed in read-only git remote", arg)
				}
				if arg != "show" && arg != "get-url" {
					return nil, fmt.Errorf("mutating git remote subcommand %q is not allowed", arg)
				}
				rSub = arg
			} else if strings.HasPrefix(arg, "-") {
				okFlag := (rSub == "show" && arg == "-n") || (rSub == "get-url" && (arg == "--push" || arg == "--all"))
				if !okFlag {
					return nil, fmt.Errorf("flag %q is not allowed for git remote %s", arg, rSub)
				}
				if rSub == "show" && arg == "-n" {
					hasNoQuery = true
				}
			} else if strings.Contains(arg, "://") || strings.ContainsAny(arg, `:/\`) {
				return nil, fmt.Errorf("remote target %q must be a configured remote name, not a URL or path", arg)
			}
		}
		if rSub == "show" && !hasNoQuery {
			return nil, errors.New("git remote show requires -n in read-only mode to avoid network access")
		}
	}

	if subcmd != "branch" && subcmd != "tag" && subcmd != "remote" {
		if err := validateGitPathArgs(workRoot, rest); err != nil {
			return nil, err
		}
	}

	out := make([]string, 0, len(rest)+2)
	out = append(out, "--no-pager", subcmd)
	out = append(out, rest...)
	return out, nil
}

func validateGitPathArgs(workRoot string, args []string) error {
	afterDashDash := false
	for _, a := range args {
		if a == "--" {
			afterDashDash = true
			continue
		}
		if !afterDashDash && strings.HasPrefix(a, "-") {
			continue
		}
		if err := validateSingleGitArg(workRoot, a, afterDashDash); err != nil {
			return err
		}
	}
	return nil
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

func validateSingleGitArg(workRoot, arg string, afterDashDash bool) error {
	p := arg
	isPathspec := false
	if strings.HasPrefix(p, ":") {
		if afterDashDash || strings.HasPrefix(p, ":(") || strings.HasPrefix(p, ":/") || strings.HasPrefix(p, ":!") || strings.HasPrefix(p, ":^") {
			isPathspec = true
			rest := p[1:]
			if strings.HasPrefix(rest, "(") {
				end := strings.IndexByte(rest, ')')
				if end < 0 {
					return fmt.Errorf("malformed git pathspec %q", arg)
				}
				rest = rest[end+1:]
			} else {
				rest = strings.TrimLeft(rest, "/!^*")
			}
			p = rest
			if p == "" {
				return nil
			}
		}
	}
	if strings.HasPrefix(p, "/") || strings.HasPrefix(p, `\`) || strings.HasPrefix(p, "~") || filepath.IsAbs(p) || hasWindowsDrivePrefix(p) || hasParentTraversal(p) {
		return fmt.Errorf("git argument %q escapes workspace root", arg)
	}
	if workRoot != "" && (afterDashDash || isPathspec) {
		if _, _, err := resolveContainedPath(workRoot, p); err != nil {
			return fmt.Errorf("git path %q escapes workspace root", arg)
		}
	} else if workRoot != "" {
		// If a pre-"--" argument resolves to an existing path (including a symlink
		// inside the workspace), ensure it stays inside workRoot.
		if _, err := os.Lstat(filepath.Join(workRoot, p)); err == nil {
			if _, _, rerr := resolveContainedPath(workRoot, p); rerr != nil {
				return fmt.Errorf("git path %q escapes workspace root", arg)
			}
		}
	}
	return nil
}

func sanitizedChildEnv() []string {
	env := os.Environ()
	out := make([]string, 0, len(env))
	for _, kv := range env {
		k, _, _ := strings.Cut(kv, "=")
		up := strings.ToUpper(k)
		if up == "AIDE_TOOLS_TOKEN" || up == "AIDE_TOOLS_SOCKET" ||
			up == "HERMESH_TOOLS_TOKEN" || up == "HERMESH_TOOLS_SOCKET" {
			continue
		}
		out = append(out, kv)
	}
	return out
}

func runReadonlyGitQuery(ctx context.Context, workRoot, searchAbs, pattern string) (string, error) {
	args, err := validateReadonlyGitArgs(workRoot, pattern)
	if err != nil {
		return "", err
	}
	dir := searchAbs
	if st, err := os.Stat(dir); err != nil || !st.IsDir() {
		dir = filepath.Dir(dir)
	}
	if !isPathInsideRoot(workRoot, dir) {
		dir = workRoot
	}

	runCtx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()

	cmd := exec.CommandContext(runCtx, "git", args...)
	cmd.Dir = dir
	cmd.Env = append(sanitizedChildEnv(),
		"GIT_TERMINAL_PROMPT=0",
		"GIT_OPTIONAL_LOCKS=0",
		"PAGER=cat",
	)
	out, err := cmd.CombinedOutput()
	text := strings.TrimRight(string(out), "\r\n")
	if err != nil {
		if text != "" {
			return fmt.Sprintf("ERROR (%v):\n%s", err, text), nil
		}
		return fmt.Sprintf("ERROR: %v", err), nil
	}
	if text == "" {
		return "(empty output)", nil
	}
	return text, nil
}

// --- Shared workspace containment helpers ---

func resolveWorkRoot(workDir string) (string, error) {
	raw := strings.TrimSpace(workDir)
	if raw == "" {
		cwd, err := os.Getwd()
		if err != nil {
			return "", err
		}
		raw = cwd
	}
	abs, err := filepath.Abs(raw)
	if err != nil {
		return "", err
	}
	real, err := filepath.EvalSymlinks(abs)
	if err != nil {
		if os.IsNotExist(err) {
			return "", fmt.Errorf("workspace directory does not exist: %s", abs)
		}
		return abs, nil
	}
	return real, nil
}

func canonicalizeTargetAncestors(absPath string) string {
	real, err := filepath.EvalSymlinks(absPath)
	if err == nil {
		return real
	}
	var tail []string
	cur := absPath
	for {
		parent := filepath.Dir(cur)
		if parent == cur {
			return absPath
		}
		tail = append(tail, filepath.Base(cur))
		cur = parent
		if realParent, err := filepath.EvalSymlinks(cur); err == nil {
			slices.Reverse(tail)
			parts := append([]string{realParent}, tail...)
			return filepath.Join(parts...)
		}
	}
}

func isPathInsideRoot(workRoot, target string) bool {
	rel, err := filepath.Rel(workRoot, target)
	if err != nil {
		return false
	}
	if rel == "." {
		return true
	}
	if rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) || filepath.IsAbs(rel) {
		return false
	}
	if runtime.GOOS == "windows" {
		if !strings.EqualFold(filepath.VolumeName(workRoot), filepath.VolumeName(target)) {
			return false
		}
	}
	return true
}

func resolveContainedPath(workRoot, userPath string) (string, string, error) {
	trimmed := strings.TrimSpace(userPath)
	if trimmed == "" {
		return workRoot, ".", nil
	}
	var abs string
	if filepath.IsAbs(trimmed) {
		abs = filepath.Clean(trimmed)
	} else {
		abs = filepath.Join(workRoot, trimmed)
	}
	canon := canonicalizeTargetAncestors(abs)
	if !isPathInsideRoot(workRoot, canon) {
		return "", "", fmt.Errorf("path %q escapes workspace root", userPath)
	}
	if !filepath.IsAbs(trimmed) && !isPathInsideRoot(workRoot, abs) {
		return "", "", fmt.Errorf("path %q escapes workspace root", userPath)
	}
	rel, err := filepath.Rel(workRoot, canon)
	if err != nil {
		return "", "", fmt.Errorf("path %q escapes workspace root", userPath)
	}
	return canon, filepath.ToSlash(rel), nil
}

func isGitInternalPath(p string) bool {
	norm := strings.ReplaceAll(p, `\`, "/")
	for _, seg := range strings.Split(norm, "/") {
		if seg == "" {
			continue
		}
		s := strings.ToLower(seg)
		s = strings.TrimRight(s, ". ")
		if idx := strings.IndexByte(s, ':'); idx >= 0 {
			s = strings.TrimRight(s[:idx], ". ")
		}
		if s == ".git" {
			return true
		}
	}
	return false
}

func detectUTF16BOM(b []byte) string {
	if len(b) < 2 {
		return ""
	}
	if b[0] == 0xff && b[1] == 0xfe {
		if len(b) >= 4 && b[2] == 0x00 && b[3] == 0x00 {
			return "UTF-32 LE"
		}
		return "UTF-16 LE"
	}
	if b[0] == 0xfe && b[1] == 0xff {
		return "UTF-16 BE"
	}
	return ""
}
