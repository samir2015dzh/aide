// Package agytools implements inline tool output slimming (ticket #213; ported
// from agy-fast src/utils/output-filter.ts and src/utils/spill.ts) and the
// three-tool Antigravity batch MCP suite batch_search, apply_edits, and
// quick_outline (ticket #212; ported from agy-fast src/tools/* and agy-dart
// context/lib/code-outline.js).
package agytools

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"time"
	"unicode/utf8"
)

const (
	// MaxInlineBytes caps inline tool responses at 8.8 KB UTF-8 so Antigravity
	// never spills tool results into temporary files requiring an extra read turn.
	MaxInlineBytes = 8800

	// MaxSpillBytes caps full raw spill files written to disk at 2 MiB.
	MaxSpillBytes = 2 << 20

	maxSpillFiles     = 20
	minFoldRunLines   = 4
	protectedTailRows = 15
)

// SlimOptions configures SlimToolOutput.
type SlimOptions struct {
	MaxBytes int
	SpillDir string
	ToolName string
	IsError  bool
}

// SlimResult reports the slimmed text, byte accounting, folded noise count,
// and optional spill file path.
type SlimResult struct {
	Text              string
	Slimmed           bool
	RawBytes          int
	KeptBytes         int
	RemovedNoiseLines int
	SpillPath         string
}

var (
	ansiRE = regexp.MustCompile(`\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])`)

	lineEraseCSIRE       = regexp.MustCompile(`\x1b\[(?:2K|0?K)`)
	leadingClearToEOLRE  = regexp.MustCompile(`^(?:\x1b\[0?K)+`)
	benignZeroLeadingRE  = regexp.MustCompile(`(?i)\b(?:0|no)\s+(?:errors?|warnings?|fail(?:ed|ures?|ing)?)(?:\(s\))?\b`)
	benignZeroTrailingRE = regexp.MustCompile(`(?i)\b(?:errors?|warnings?|failures?|failed|failing)\s*(?:[:=]\s*0\b|\(\s*0\s*\))`)

	errorAnchorRE = regexp.MustCompile(`(?:FAIL\b|ERROR\b|error:|panic:|Traceback\b|error TS\d*)`)
	dangerFoldRE  = regexp.MustCompile(`(?i)(?:\berr!|\b(?:errors?|fail(?:ed|ing|ure|ures)?|warnings?|exceptions?|tracebacks?|panics?|fatals?|assertions?|timed out|timeout|denied|segfault|sigsegv|sigkill)\b|error:|panic:|Traceback|error TS)`)

	progressPassRE = regexp.MustCompile(`^(?:` +
		`[✓✔]\s+\S|` +
		`PASS\s+\S|` +
		`---\s+PASS:\s*\S|` +
		`===\s+(?:RUN|PAUSE|CONT)\s+\S|` +
		`ok\t\S|` +
		`ok\s+\S+\s+(?:\d+(?:\.\d+)?s|\(cached\))|` +
		`test\s+\S+\s+\.\.\.\s+ok\b|` +
		`(?:Compiling|Checking|Downloading|Downloaded|Updating|Fresh|Locking|Packaging|Documenting|Finished)\s+\S|` +
		`go:\s+downloading\s+\S|` +
		`>\s+Task\s+:[\w:.-]+\s+(?:UP-TO-DATE|FROM-CACHE|NO-SOURCE|SKIPPED)\s*$|` +
		`(?:\[\s*\d+/\d+\]|\(\s*\d+/\d+\)|\d{1,3}%)\s+\S` +
		`)`)

	digitsRE = regexp.MustCompile(`\d+`)
)

// SlimToolOutput normalizes terminal output (stripping ANSI escapes, resolving
// carriage-return progress overwrites, and folding repetitive/passing progress
// runs) and bounds inline output to MaxInlineBytes with explicit non-silent
// truncation footers and optional raw spill files.
func SlimToolOutput(raw string, opts SlimOptions) SlimResult {
	maxBytes := opts.MaxBytes
	if maxBytes <= 0 {
		maxBytes = MaxInlineBytes
	}
	rawBytes := len(raw)
	if rawBytes == 0 {
		return SlimResult{}
	}

	normLines := normalizeTerminalLines(raw)
	totalLines := len(normLines)
	foldedLines, removedNoise := foldNoiseLines(normLines)
	normText := strings.Join(foldedLines, "\n")

	if len(normText) <= maxBytes {
		if removedNoise > 0 {
			note := fmt.Sprintf("\n[Aide slimmed output: folded %d repetitive/progress lines.]", removedNoise)
			if len(normText)+len(note) <= maxBytes {
				return SlimResult{
					Text:              normText + note,
					Slimmed:           true,
					RawBytes:          rawBytes,
					KeptBytes:         len(normText),
					RemovedNoiseLines: removedNoise,
				}
			}
		} else {
			return SlimResult{
				Text:              normText,
				Slimmed:           rawBytes > maxBytes,
				RawBytes:          rawBytes,
				KeptBytes:         len(normText),
				RemovedNoiseLines: 0,
			}
		}
	}

	var spillPath string
	if strings.TrimSpace(opts.SpillDir) != "" {
		spillPath = writeSpillFile(raw, opts.SpillDir, opts.ToolName)
	}

	worstFooter := formatSlimFooter(maxBytes, rawBytes, totalLines, spillPath)
	availBytes := maxBytes - len(worstFooter)
	if availBytes < 32 {
		text := sliceUTF8Head(normText, maxBytes)
		return SlimResult{
			Text:              text,
			Slimmed:           true,
			RawBytes:          rawBytes,
			KeptBytes:         len(text),
			RemovedNoiseLines: removedNoise,
			SpillPath:         spillPath,
		}
	}

	errIdx := findFirstErrorAnchorLine(foldedLines)
	var body string
	if opts.IsError || errIdx >= 0 {
		body = sliceErrorPreserving(foldedLines, normText, errIdx, availBytes)
	} else {
		body = sliceHeadTail38_62(normText, availBytes)
	}
	keptBytes := len(body)
	footer := formatSlimFooter(keptBytes, rawBytes, totalLines, spillPath)
	combined := body + footer
	if len(combined) > maxBytes {
		trim := len(combined) - maxBytes
		if trim < len(body) {
			body = sliceUTF8Head(body, len(body)-trim)
			keptBytes = len(body)
			footer = formatSlimFooter(keptBytes, rawBytes, totalLines, spillPath)
			combined = body + footer
		}
		if len(combined) > maxBytes {
			combined = sliceUTF8Head(combined, maxBytes)
		}
	}

	return SlimResult{
		Text:              combined,
		Slimmed:           true,
		RawBytes:          rawBytes,
		KeptBytes:         keptBytes,
		RemovedNoiseLines: removedNoise,
		SpillPath:         spillPath,
	}
}

func formatSlimFooter(keptBytes, rawBytes, lines int, spillPath string) string {
	if spillPath != "" {
		return fmt.Sprintf(
			"\n\n[Aide slimmed output: kept %d of %d bytes (%d lines). Full output saved at: %s — read specific line ranges if needed.]",
			keptBytes, rawBytes, lines, spillPath,
		)
	}
	return fmt.Sprintf(
		"\n\n[Aide slimmed output: kept %d of %d bytes (%d lines).]",
		keptBytes, rawBytes, lines,
	)
}

func stripANSI(s string) string {
	if !strings.ContainsRune(s, '\x1b') {
		return s
	}
	return ansiRE.ReplaceAllString(s, "")
}

func normalizeTerminalLines(raw string) []string {
	unified := strings.ReplaceAll(raw, "\r\n", "\n")
	rawLines := strings.Split(unified, "\n")
	out := make([]string, 0, len(rawLines))

	for _, rawLine := range rawLines {
		if rawLine == "" {
			out = append(out, "")
			continue
		}
		hadLineErase := strings.ContainsRune(rawLine, '\x1b') && lineEraseCSIRE.MatchString(rawLine)
		working := rawLine
		if idx := strings.LastIndex(working, "\x1b[2K"); idx >= 0 {
			working = working[idx+4:]
		}
		if !strings.ContainsRune(working, '\r') && !hadLineErase {
			out = append(out, stripANSI(working))
			continue
		}
		frames := strings.Split(working, "\r")
		current := ""
		for idx, seg := range frames {
			if idx > 0 && leadingClearToEOLRE.MatchString(seg) {
				seg = leadingClearToEOLRE.ReplaceAllString(seg, "")
				current = stripANSI(seg)
				continue
			}
			clean := stripANSI(seg)
			if clean != "" {
				current = clean
			}
		}
		if hadLineErase && current == "" {
			continue
		}
		out = append(out, current)
	}

	for len(out) > 1 && out[len(out)-1] == "" {
		out = out[:len(out)-1]
	}
	return out
}

func stripBenignZeroCounts(line string) string {
	s := benignZeroLeadingRE.ReplaceAllString(line, " ")
	return benignZeroTrailingRE.ReplaceAllString(s, " ")
}

func hasDangerToken(line string) bool {
	cleaned := stripBenignZeroCounts(line)
	return dangerFoldRE.MatchString(cleaned)
}

func isProgressPassLine(line string) bool {
	trimmed := strings.TrimSpace(line)
	if trimmed == "" {
		return false
	}
	if strings.HasPrefix(trimmed, "--- PASS:") || strings.HasPrefix(trimmed, "ok\t") {
		return true
	}
	if hasDangerToken(trimmed) {
		return false
	}
	return progressPassRE.MatchString(trimmed)
}

func repetitionSignature(line string) string {
	trimmed := strings.TrimSpace(line)
	if len(trimmed) < 6 || hasDangerToken(trimmed) {
		return ""
	}
	return digitsRE.ReplaceAllString(trimmed, "#")
}

func foldNoiseLines(lines []string) ([]string, int) {
	foldableEnd := len(lines) - protectedTailRows
	if foldableEnd < minFoldRunLines {
		return lines, 0
	}

	var out []string
	removed := 0
	i := 0
	for i < foldableEnd {
		line := lines[i]
		if isProgressPassLine(line) {
			start := i
			lastMatch := i
			count := 1
			i++
			for i < foldableEnd {
				cur := lines[i]
				if isProgressPassLine(cur) {
					lastMatch = i
					count++
					i++
				} else if strings.TrimSpace(cur) == "" {
					i++
				} else {
					break
				}
			}
			if count >= minFoldRunLines {
				runLen := lastMatch - start + 1
				marker := fmt.Sprintf("... [folded %d repetitive/progress lines] ...", runLen)
				if runBytes(lines[start:lastMatch+1]) > len(marker) {
					out = append(out, marker)
					removed += runLen
					i = lastMatch + 1
					continue
				}
			}
			out = append(out, lines[start:lastMatch+1]...)
			i = lastMatch + 1
			continue
		}

		sig := repetitionSignature(line)
		if sig != "" {
			start := i
			i++
			for i < foldableEnd && repetitionSignature(lines[i]) == sig {
				i++
			}
			runLen := i - start
			if runLen >= minFoldRunLines {
				// Keep first line as exemplar and fold remaining runLen-1 lines if >=4 total.
				folded := runLen - 1
				marker := fmt.Sprintf("... [folded %d repetitive/progress lines] ...", folded)
				if runBytes(lines[start+1:i]) > len(marker) {
					out = append(out, lines[start], marker)
					removed += folded
					continue
				}
			}
			out = append(out, lines[start:i]...)
			continue
		}

		out = append(out, line)
		i++
	}
	out = append(out, lines[foldableEnd:]...)
	return out, removed
}

func runBytes(lines []string) int {
	if len(lines) == 0 {
		return 0
	}
	n := len(lines) - 1
	for _, l := range lines {
		n += len(l)
	}
	return n
}

func findFirstErrorAnchorLine(lines []string) int {
	for i, line := range lines {
		cleaned := stripBenignZeroCounts(line)
		if errorAnchorRE.MatchString(cleaned) {
			return i
		}
	}
	return -1
}

func sliceHeadTail38_62(text string, maxBytes int) string {
	if len(text) <= maxBytes {
		return text
	}
	const marker = "\n... [omitted middle] ...\n"
	if maxBytes <= len(marker)+32 {
		return sliceUTF8Head(text, maxBytes)
	}
	contentBudget := maxBytes - len(marker)
	headBudget := max(16, int(float64(contentBudget)*0.38))
	head := sliceUTF8HeadSnapNewline(text, headBudget)
	tailBudget := max(16, contentBudget-len(head))
	tail := sliceUTF8TailSnapNewline(text, tailBudget)
	res := head + marker + tail
	if len(res) > maxBytes {
		return sliceUTF8Head(res, maxBytes)
	}
	return res
}

func sliceErrorPreserving(lines []string, fullText string, errIdx int, maxBytes int) string {
	if len(fullText) <= maxBytes {
		return fullText
	}
	const sep = "\n... [omitted] ...\n"
	if errIdx < 0 || maxBytes <= 2*len(sep)+64 {
		// Error output without a distinct middle anchor: preserve 25% head + 75% tail.
		if maxBytes <= len(sep)+32 {
			return sliceUTF8Tail(fullText, maxBytes)
		}
		contentBudget := maxBytes - len(sep)
		headBudget := max(16, int(float64(contentBudget)*0.25))
		head := sliceUTF8HeadSnapNewline(fullText, headBudget)
		tail := sliceUTF8TailSnapNewline(fullText, contentBudget-len(head))
		res := head + sep + tail
		if len(res) > maxBytes {
			return sliceUTF8Tail(res, maxBytes)
		}
		return res
	}

	winStart := max(0, errIdx-3)
	winEnd := min(len(lines)-1, errIdx+3)
	errWindow := strings.Join(lines[winStart:winEnd+1], "\n")

	contentBudget := maxBytes - 2*len(sep)
	headBudget := max(16, int(float64(contentBudget)*0.15))
	errBudget := max(32, int(float64(contentBudget)*0.35))

	prefixText := strings.Join(lines[:winStart], "\n")
	suffixText := strings.Join(lines[winEnd+1:], "\n")

	// When the error window sits at the very start or end, avoid empty/duplicate splits.
	if prefixText == "" {
		errClipped := sliceUTF8Head(errWindow, errBudget+headBudget)
		rem := maxBytes - len(errClipped) - len(sep)
		if suffixText == "" || rem <= 16 {
			return sliceUTF8Head(errClipped, maxBytes)
		}
		tail := sliceUTF8TailSnapNewline(suffixText, rem)
		return errClipped + sep + tail
	}
	if suffixText == "" {
		errClipped := sliceUTF8Tail(errWindow, maxBytes-headBudget-len(sep))
		head := sliceUTF8HeadSnapNewline(prefixText, maxBytes-len(errClipped)-len(sep))
		return head + sep + errClipped
	}

	head := sliceUTF8HeadSnapNewline(prefixText, headBudget)
	mid := sliceUTF8Head(errWindow, errBudget)
	tailBudget := max(16, contentBudget-len(head)-len(mid))
	tail := sliceUTF8TailSnapNewline(suffixText, tailBudget)

	res := head + sep + mid + sep + tail
	if len(res) > maxBytes {
		return sliceUTF8Head(res, maxBytes)
	}
	return res
}

func sliceUTF8Head(s string, maxBytes int) string {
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
	return s[:cut]
}

func sliceUTF8Tail(s string, maxBytes int) string {
	if maxBytes <= 0 {
		return ""
	}
	if len(s) <= maxBytes {
		return s
	}
	start := len(s) - maxBytes
	for start < len(s) && !utf8.RuneStart(s[start]) {
		start++
	}
	return s[start:]
}

func sliceUTF8HeadSnapNewline(s string, maxBytes int) string {
	head := sliceUTF8Head(s, maxBytes)
	if len(head) == len(s) {
		return head
	}
	if nl := strings.LastIndexByte(head, '\n'); nl > 0 && nl >= maxBytes/2 {
		return head[:nl]
	}
	return head
}

func sliceUTF8TailSnapNewline(s string, maxBytes int) string {
	tail := sliceUTF8Tail(s, maxBytes)
	if len(tail) == len(s) {
		return tail
	}
	if nl := strings.IndexByte(tail, '\n'); nl >= 0 && len(tail)-(nl+1) >= maxBytes/2 {
		return tail[nl+1:]
	}
	return tail
}

func sanitizeSpillToolName(name string) string {
	var b strings.Builder
	for i := 0; i < len(name) && b.Len() < 32; i++ {
		c := name[i]
		if (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-' {
			b.WriteByte(c)
		} else {
			b.WriteByte('_')
		}
	}
	out := strings.Trim(b.String(), "_-")
	if out == "" {
		return "tool"
	}
	return out
}

func writeSpillFile(raw, spillDir, toolName string) string {
	spillDir = strings.TrimSpace(spillDir)
	if spillDir == "" {
		return ""
	}
	if lst, err := os.Lstat(spillDir); err == nil {
		if lst.Mode()&os.ModeSymlink != 0 || !lst.IsDir() {
			return ""
		}
	}
	if err := os.MkdirAll(spillDir, 0o700); err != nil {
		return ""
	}
	if lst, err := os.Lstat(spillDir); err != nil || lst.Mode()&os.ModeSymlink != 0 || !lst.IsDir() {
		return ""
	}
	if runtime.GOOS != "windows" {
		_ = os.Chmod(spillDir, 0o700)
	}

	payload := raw
	if len(payload) > MaxSpillBytes {
		const capNote = "\n... [spill capped at 2 MiB]\n"
		payload = sliceUTF8Head(payload, MaxSpillBytes-len(capNote)) + capNote
	}

	safeName := sanitizeSpillToolName(toolName)
	baseNano := time.Now().UnixNano()
	var writtenName, writtenPath string
	for attempt := int64(0); attempt < 8; attempt++ {
		name := fmt.Sprintf("tool-output-%s-%d.txt", safeName, baseNano+attempt)
		full := filepath.Join(spillDir, name)
		f, err := os.OpenFile(full, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
		if err != nil {
			if os.IsExist(err) {
				continue
			}
			return ""
		}
		_, werr := f.WriteString(payload)
		if runtime.GOOS != "windows" {
			_ = f.Chmod(0o600)
		}
		cerr := f.Close()
		if werr != nil || cerr != nil {
			_ = os.Remove(full)
			return ""
		}
		writtenName = name
		writtenPath = full
		break
	}
	if writtenPath == "" {
		return ""
	}

	rotateSpillDir(spillDir, writtenName)
	return writtenPath
}

func rotateSpillDir(spillDir, keepName string) {
	entries, err := os.ReadDir(spillDir)
	if err != nil {
		return
	}
	type item struct {
		name  string
		path  string
		mtime int64
	}
	var items []item
	for _, ent := range entries {
		name := ent.Name()
		if !strings.HasPrefix(name, "tool-output-") || !strings.HasSuffix(name, ".txt") {
			continue
		}
		full := filepath.Join(spillDir, name)
		st, err := os.Lstat(full)
		if err != nil || st.Mode()&os.ModeSymlink != 0 || !st.Mode().IsRegular() {
			continue
		}
		items = append(items, item{name: name, path: full, mtime: st.ModTime().UnixNano()})
	}
	if len(items) <= maxSpillFiles {
		return
	}
	slices.SortFunc(items, func(a, b item) int {
		if a.name == keepName && b.name != keepName {
			return -1
		}
		if b.name == keepName && a.name != keepName {
			return 1
		}
		if a.mtime != b.mtime {
			if b.mtime > a.mtime {
				return 1
			}
			return -1
		}
		return strings.Compare(b.name, a.name)
	})
	for _, it := range items[maxSpillFiles:] {
		if it.name == keepName {
			continue
		}
		_ = os.Remove(it.path)
	}
}

// computeWaterFillBudgets allocates totalBudget across items of sizes so small
// items keep 100% of their size and donate unused budget to larger items.
func computeWaterFillBudgets(sizes []int, totalBudget int) []int {
	budgets := make([]int, len(sizes))
	if len(sizes) == 0 || totalBudget <= 0 {
		return budgets
	}
	type indexed struct {
		idx  int
		size int
	}
	order := make([]indexed, len(sizes))
	for i, s := range sizes {
		if s < 0 {
			s = 0
		}
		order[i] = indexed{idx: i, size: s}
	}
	slices.SortFunc(order, func(a, b indexed) int {
		if a.size != b.size {
			return a.size - b.size
		}
		return a.idx - b.idx
	})
	rem := totalBudget
	for i := 0; i < len(order); i++ {
		remCount := len(order) - i
		share := rem / remCount
		if order[i].size <= share {
			budgets[order[i].idx] = order[i].size
			rem -= order[i].size
		} else {
			for j := i; j < len(order); j++ {
				rc := len(order) - j
				alloc := rem / rc
				budgets[order[j].idx] = alloc
				rem -= alloc
			}
			break
		}
	}
	return budgets
}

// fitSectionsWithSlim joins sections with "\n\n", applying water-fill per-section
// truncation when over MaxInlineBytes while writing the full un-slimmed text to
// spillDir and appending the explicit Aide slimmed footer.
func fitSectionsWithSlim(sections []string, spillDir, toolName string) string {
	if len(sections) == 0 {
		return ""
	}
	const sep = "\n\n"
	full := strings.Join(sections, sep)
	if len(full) <= MaxInlineBytes {
		return full
	}

	var spillPath string
	if strings.TrimSpace(spillDir) != "" {
		spillPath = writeSpillFile(full, spillDir, toolName)
	}
	totalLines := strings.Count(full, "\n") + 1
	worstFooter := formatSlimFooter(MaxInlineBytes, len(full), totalLines, spillPath)
	avail := MaxInlineBytes - len(worstFooter)
	sepTotal := len(sep) * (len(sections) - 1)
	if avail <= sepTotal+64 {
		res := SlimToolOutput(full, SlimOptions{MaxBytes: MaxInlineBytes, SpillDir: ""})
		return res.Text
	}

	sizes := make([]int, len(sections))
	for i, s := range sections {
		sizes[i] = len(s)
	}
	budgets := computeWaterFillBudgets(sizes, avail-sepTotal)
	fitted := make([]string, len(sections))
	for i, sec := range sections {
		b := budgets[i]
		if len(sec) <= b {
			fitted[i] = sec
			continue
		}
		const omitNote = "\n... [section truncated]"
		if b <= len(omitNote)+16 {
			fitted[i] = sliceUTF8Head(sec, b)
		} else {
			fitted[i] = sliceUTF8HeadSnapNewline(sec, b-len(omitNote)) + omitNote
		}
	}
	body := strings.Join(fitted, sep)
	if len(body) > avail {
		body = sliceUTF8HeadSnapNewline(body, avail)
	}
	footer := formatSlimFooter(len(body), len(full), totalLines, spillPath)
	out := body + footer
	if len(out) > MaxInlineBytes {
		out = sliceUTF8Head(out, MaxInlineBytes)
	}
	return out
}
