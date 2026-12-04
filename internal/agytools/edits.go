package agytools

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"time"
	"unicode/utf8"
)

const (
	maxEditFiles          = 50
	maxEditFileBytes      = 10 << 20
	maxDriftRecoveryLines = 50
	closestSnippetLines   = 20
	defaultVerifyTimeoutS = 60
	maxVerifyTimeoutS     = 300
)

// EditHunk describes one target-to-replacement edit inside a file.
type EditHunk struct {
	Target      string `json:"target"`
	Replacement string `json:"replacement"`
	StartLine   int    `json:"start_line,omitempty"`
	EndLine     int    `json:"end_line,omitempty"`
	ReplaceAll  bool   `json:"replace_all,omitempty"`
}

// UnmarshalJSON accepts both snake_case and camelCase hunk keys as well as
// common target/replacement aliases.
func (h *EditHunk) UnmarshalJSON(data []byte) error {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	pickStr := func(keys ...string) (string, bool, error) {
		for _, k := range keys {
			if v, ok := raw[k]; ok && string(v) != "null" {
				var s string
				if err := json.Unmarshal(v, &s); err != nil {
					return "", false, fmt.Errorf("field %q: %w", k, err)
				}
				return s, true, nil
			}
		}
		return "", false, nil
	}
	pickInt := func(keys ...string) (int, error) {
		for _, k := range keys {
			if v, ok := raw[k]; ok && string(v) != "null" {
				var n int
				if err := json.Unmarshal(v, &n); err != nil {
					return 0, fmt.Errorf("field %q: %w", k, err)
				}
				return n, nil
			}
		}
		return 0, nil
	}
	pickBool := func(keys ...string) (bool, error) {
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

	var err error
	if h.Target, _, err = pickStr("target", "old_string", "oldText"); err != nil {
		return err
	}
	if h.Replacement, _, err = pickStr("replacement", "new_string", "newText"); err != nil {
		return err
	}
	if h.StartLine, err = pickInt("start_line", "startLine"); err != nil {
		return err
	}
	if h.EndLine, err = pickInt("end_line", "endLine"); err != nil {
		return err
	}
	if h.ReplaceAll, err = pickBool("replace_all", "replaceAll"); err != nil {
		return err
	}
	return nil
}

// FileEdit describes hunks or file creation for a single path.
type FileEdit struct {
	Path      string     `json:"path"`
	Hunks     []EditHunk `json:"hunks,omitempty"`
	Create    *string    `json:"create,omitempty"`
	Overwrite bool       `json:"overwrite,omitempty"`
}

// ApplyEditsInput is the input payload for ApplyEdits. Edits may be a
// []FileEdit slice, a decoded JSON array ([]any), or a JSON-encoded array string.
type ApplyEditsInput struct {
	Edits            any    `json:"edits"`
	DryRun           bool   `json:"dry_run,omitempty"`
	Verify           string `json:"verify,omitempty"`
	VerifyTimeoutSec int    `json:"verify_timeout_sec,omitempty"`
}

// UnmarshalJSON accepts snake_case and camelCase options while preserving raw
// Edits (array or JSON string) for parseFileEdits.
func (in *ApplyEditsInput) UnmarshalJSON(data []byte) error {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	if v, ok := raw["edits"]; ok {
		in.Edits = v
	}
	for _, k := range []string{"dry_run", "dryRun"} {
		if v, ok := raw[k]; ok && string(v) != "null" {
			if err := json.Unmarshal(v, &in.DryRun); err != nil {
				return fmt.Errorf("field %q: %w", k, err)
			}
			break
		}
	}
	if v, ok := raw["verify"]; ok && string(v) != "null" {
		if err := json.Unmarshal(v, &in.Verify); err != nil {
			return fmt.Errorf("field \"verify\": %w", err)
		}
	}
	for _, k := range []string{"verify_timeout_sec", "verifyTimeoutSec"} {
		if v, ok := raw[k]; ok && string(v) != "null" {
			if err := json.Unmarshal(v, &in.VerifyTimeoutSec); err != nil {
				return fmt.Errorf("field %q: %w", k, err)
			}
			break
		}
	}
	return nil
}

// testCommitFaultHook allows unit tests to inject an OS write error mid-commit
// to deterministically verify rollback of already-written files.
var testCommitFaultHook func(relPath string, writeIdx int) error

type matchSpan struct {
	start       int
	end         int
	replacement string
	hunkIdx     int
}

type plannedWrite struct {
	targetPath    string
	relPath       string
	existed       bool
	originalBytes []byte
	originalMode  fs.FileMode
	newBytes      []byte
	hunkCount     int
	lineDelta     int
	created       bool
	noOp          bool
	shifted       []string
}

var tokenExtractRE = regexp.MustCompile(`[A-Za-z0-9_$]{3,}|[\p{Han}]{2,}`)

// ApplyEdits validates all target files and hunks 100% in memory first, commits
// atomically with rollback on OS write errors, and optionally runs verify when
// env.AllowVerify is true.
func ApplyEdits(ctx context.Context, env Env, in ApplyEditsInput) (string, error) {
	if env.AllowWriteFn != nil && !env.AllowWriteFn(ctx) {
		return "", errors.New("apply_edits: modifying files is not allowed in read-only mode (0 files modified)")
	}
	verifyCmd := strings.TrimSpace(in.Verify)
	allowVerify := env.AllowVerify
	if env.AllowVerifyFn != nil {
		allowVerify = env.AllowVerifyFn(ctx)
	}
	if verifyCmd != "" && !allowVerify {
		return "", errors.New("apply_edits: 'verify' requires full-access/shell permission (0 files modified)")
	}

	edits, err := parseFileEdits(in.Edits)
	if err != nil {
		return "", fmt.Errorf("apply_edits validation failed (0 files modified): %w", err)
	}
	if len(edits) == 0 {
		return "", errors.New("apply_edits validation failed (0 files modified): 'edits' must contain at least 1 file edit")
	}
	if len(edits) > maxEditFiles {
		return "", fmt.Errorf("apply_edits validation failed (0 files modified): 'edits' supports at most %d files per call (got %d)", maxEditFiles, len(edits))
	}

	workRoot, err := resolveWorkRoot(env.WorkDir)
	if err != nil {
		return "", fmt.Errorf("apply_edits: %w", err)
	}

	type mergedEdit struct {
		targetPath string
		relPath    string
		create     *string
		overwrite  bool
		hunks      []EditHunk
	}
	var order []string
	merged := map[string]*mergedEdit{}
	var valErrors []string

	for i, entry := range edits {
		rawPath := strings.TrimSpace(entry.Path)
		if rawPath == "" {
			valErrors = append(valErrors, fmt.Sprintf("edits[%d]: 'path' must be a non-empty string", i))
			continue
		}
		targetPath, relPath, pathErr := resolveAndValidateEditPath(workRoot, rawPath)
		if pathErr != nil {
			valErrors = append(valErrors, fmt.Sprintf("%s: %v", rawPath, pathErr))
			continue
		}
		if isGitInternalPath(rawPath) || isGitInternalPath(relPath) || isGitInternalPath(targetPath) {
			valErrors = append(valErrors, fmt.Sprintf("%s: refusing to modify Git internal metadata (.git)", relPath))
			continue
		}

		hasCreate := entry.Create != nil
		hasHunks := len(entry.Hunks) > 0
		if !hasCreate && !hasHunks {
			valErrors = append(valErrors, fmt.Sprintf("%s: specify either non-empty 'hunks' or 'create'", relPath))
			continue
		}
		if hasCreate && hasHunks {
			valErrors = append(valErrors, fmt.Sprintf("%s: cannot specify both 'create' and 'hunks' on the same entry", relPath))
			continue
		}

		if cur, exists := merged[targetPath]; !exists {
			order = append(order, targetPath)
			cp := &mergedEdit{
				targetPath: targetPath,
				relPath:    relPath,
				create:     entry.Create,
				overwrite:  entry.Overwrite,
				hunks:      slices.Clone(entry.Hunks),
			}
			merged[targetPath] = cp
		} else {
			if hasCreate || cur.create != nil {
				valErrors = append(valErrors, fmt.Sprintf("%s: duplicate entries cannot mix 'create' with other edits", relPath))
				continue
			}
			cur.hunks = append(cur.hunks, entry.Hunks...)
		}
	}

	if len(valErrors) > 0 {
		return "", formatValidationFailure(valErrors)
	}

	var plans []plannedWrite
	for _, key := range order {
		item := merged[key]
		if item.create != nil {
			plan, pErr := planFileCreate(item.targetPath, item.relPath, *item.create, item.overwrite)
			if pErr != nil {
				valErrors = append(valErrors, pErr.Error())
				continue
			}
			plans = append(plans, plan)
			continue
		}

		plan, hunkErrs := planFileHunks(item.targetPath, item.relPath, item.hunks)
		if len(hunkErrs) > 0 {
			valErrors = append(valErrors, hunkErrs...)
			continue
		}
		plans = append(plans, plan)
	}

	if len(valErrors) > 0 {
		return "", formatValidationFailure(valErrors)
	}

	var summaryLines []string
	noOpCount := 0
	for _, p := range plans {
		if p.noOp {
			noOpCount++
			summaryLines = append(summaryLines, fmt.Sprintf("- %s: unchanged (%d hunk(s))", p.relPath, p.hunkCount))
			continue
		}
		deltaStr := fmt.Sprintf("%+d lines", p.lineDelta)
		if p.lineDelta == 0 {
			deltaStr = "0 line delta"
		}
		if p.created {
			summaryLines = append(summaryLines, fmt.Sprintf("- %s: created (%s)", p.relPath, deltaStr))
		} else {
			extra := ""
			if len(p.shifted) > 0 {
				extra = fmt.Sprintf(" [drift-recovered: %s]", strings.Join(p.shifted, ", "))
			}
			summaryLines = append(summaryLines, fmt.Sprintf("- %s: applied %d hunk(s) (%s)%s", p.relPath, p.hunkCount, deltaStr, extra))
		}
	}

	if in.DryRun {
		header := fmt.Sprintf("Dry run passed (%d file(s) validated, 0 written):", len(plans))
		out := header + "\n" + strings.Join(summaryLines, "\n")
		return SlimToolOutput(out, SlimOptions{MaxBytes: MaxInlineBytes, SpillDir: env.SpillDir, ToolName: "apply_edits"}).Text, nil
	}

	if err := commitPlansAtomically(plans); err != nil {
		return "", fmt.Errorf("apply_edits commit failed (changes rolled back): %w", err)
	}

	writtenCount := len(plans) - noOpCount
	header := fmt.Sprintf("Applied edits (%d file(s) written", writtenCount)
	if noOpCount > 0 {
		header += fmt.Sprintf(", %d unchanged", noOpCount)
	}
	header += "):"
	appliedSection := header + "\n" + strings.Join(summaryLines, "\n")

	if verifyCmd == "" {
		return SlimToolOutput(appliedSection, SlimOptions{MaxBytes: MaxInlineBytes, SpillDir: env.SpillDir, ToolName: "apply_edits"}).Text, nil
	}

	timeoutSec := in.VerifyTimeoutSec
	if timeoutSec <= 0 {
		timeoutSec = defaultVerifyTimeoutS
	} else if timeoutSec > maxVerifyTimeoutS {
		timeoutSec = maxVerifyTimeoutS
	}
	verifyHeader, verifyRaw, verifyFailed := runVerifyCommand(ctx, workRoot, verifyCmd, time.Duration(timeoutSec)*time.Second)

	// Fit appliedSection + verify output strictly within MaxInlineBytes.
	prefix := appliedSection + "\n\n" + verifyHeader + "\n"
	if len(prefix) > MaxInlineBytes/2 {
		appliedSection = sliceUTF8HeadSnapNewline(appliedSection, MaxInlineBytes/3) + "\n... [edit summary condensed]"
		prefix = appliedSection + "\n\n" + verifyHeader + "\n"
	}
	verifyBudget := max(256, MaxInlineBytes-len(prefix))
	slimVerify := SlimToolOutput(verifyRaw, SlimOptions{
		MaxBytes: verifyBudget,
		SpillDir: env.SpillDir,
		ToolName: "apply_edits_verify",
		IsError:  verifyFailed,
	})
	combined := prefix + slimVerify.Text
	if len(combined) > MaxInlineBytes {
		combined = sliceUTF8Head(combined, MaxInlineBytes)
	}
	return combined, nil
}

func parseFileEdits(raw any) ([]FileEdit, error) {
	if raw == nil {
		return nil, errors.New("'edits' is required")
	}
	switch v := raw.(type) {
	case []FileEdit:
		return v, nil
	case string:
		trimmed := strings.TrimSpace(v)
		if trimmed == "" {
			return nil, errors.New("'edits' string is empty")
		}
		var out []FileEdit
		if err := json.Unmarshal([]byte(trimmed), &out); err != nil {
			return nil, fmt.Errorf("invalid 'edits' JSON string: %w", err)
		}
		return out, nil
	case json.RawMessage:
		return unmarshalEditsRawBytes(v)
	case []byte:
		return unmarshalEditsRawBytes(v)
	default:
		b, err := json.Marshal(v)
		if err != nil {
			return nil, fmt.Errorf("invalid 'edits' value: %w", err)
		}
		return unmarshalEditsRawBytes(b)
	}
}

func unmarshalEditsRawBytes(b []byte) ([]FileEdit, error) {
	trimmed := bytes.TrimSpace(b)
	if len(trimmed) == 0 || string(trimmed) == "null" {
		return nil, errors.New("'edits' is empty")
	}
	if trimmed[0] == '"' {
		var s string
		if err := json.Unmarshal(trimmed, &s); err != nil {
			return nil, fmt.Errorf("invalid 'edits' JSON string: %w", err)
		}
		var out []FileEdit
		if err := json.Unmarshal([]byte(strings.TrimSpace(s)), &out); err != nil {
			return nil, fmt.Errorf("invalid 'edits' JSON array inside string: %w", err)
		}
		return out, nil
	}
	var out []FileEdit
	if err := json.Unmarshal(trimmed, &out); err != nil {
		return nil, fmt.Errorf("invalid 'edits' JSON array: %w", err)
	}
	return out, nil
}

func resolveAndValidateEditPath(workRoot, userPath string) (string, string, error) {
	trimmed := strings.TrimSpace(userPath)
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

	// Reject any symlink component at or inside workRoot (never follow symlinks on write).
	relFromWork, err := filepath.Rel(workRoot, abs)
	if err == nil && relFromWork != "." && !strings.HasPrefix(relFromWork, "..") {
		cur := workRoot
		for _, comp := range strings.Split(filepath.ToSlash(relFromWork), "/") {
			if comp == "" || comp == "." {
				continue
			}
			cur = filepath.Join(cur, comp)
			lst, lerr := os.Lstat(cur)
			if lerr != nil {
				if os.IsNotExist(lerr) {
					break
				}
				return "", "", lerr
			}
			if lst.Mode()&os.ModeSymlink != 0 {
				return "", "", fmt.Errorf("refusing to modify symlink path %q", userPath)
			}
		}
	}
	if lst, lerr := os.Lstat(canon); lerr == nil && lst.Mode()&os.ModeSymlink != 0 {
		return "", "", fmt.Errorf("refusing to modify symlink path %q", userPath)
	}

	rel, err := filepath.Rel(workRoot, canon)
	if err != nil {
		return "", "", fmt.Errorf("path %q escapes workspace root", userPath)
	}
	return canon, filepath.ToSlash(rel), nil
}

func planFileCreate(targetPath, relPath, content string, overwrite bool) (plannedWrite, error) {
	if !utf8.ValidString(content) || strings.ContainsRune(content, 0) {
		return plannedWrite{}, fmt.Errorf("%s: 'create' content must be valid UTF-8 text without NUL bytes", relPath)
	}

	existed := false
	var origBytes []byte
	origMode := fs.FileMode(0o644)

	lst, err := os.Lstat(targetPath)
	if err == nil {
		if lst.Mode()&os.ModeSymlink != 0 {
			return plannedWrite{}, fmt.Errorf("%s: refusing to overwrite symlink", relPath)
		}
		if lst.IsDir() {
			return plannedWrite{}, fmt.Errorf("%s: target path is a directory", relPath)
		}
		if !lst.Mode().IsRegular() {
			return plannedWrite{}, fmt.Errorf("%s: target path is not a regular file", relPath)
		}
		existed = true
		if !overwrite {
			return plannedWrite{}, fmt.Errorf("%s: file already exists (set overwrite: true to replace it)", relPath)
		}
		if lst.Size() > maxEditFileBytes {
			return plannedWrite{}, fmt.Errorf("%s: existing file exceeds %d bytes", relPath, maxEditFileBytes)
		}
		origBytes, err = os.ReadFile(targetPath)
		if err != nil {
			return plannedWrite{}, fmt.Errorf("%s: %w", relPath, err)
		}
		if enc := detectUTF16BOM(origBytes); enc != "" {
			return plannedWrite{}, fmt.Errorf("%s: %s encoded file is not supported", relPath, enc)
		}
		if isBinaryBytes(origBytes) {
			return plannedWrite{}, fmt.Errorf("%s: refusing to overwrite binary file", relPath)
		}
		if !utf8.Valid(origBytes) {
			return plannedWrite{}, fmt.Errorf("%s: existing file is not valid UTF-8", relPath)
		}
		origMode = lst.Mode().Perm()
	} else if !os.IsNotExist(err) {
		return plannedWrite{}, fmt.Errorf("%s: %w", relPath, err)
	}

	origHadBOM := hasUTF8BOM(origBytes)
	newText := content
	if origHadBOM && !strings.HasPrefix(newText, "\ufeff") {
		newText = "\ufeff" + newText
	}
	cleanNew := strings.TrimPrefix(newText, "\ufeff")
	var oldLines int
	if existed {
		oldBody := origBytes
		if origHadBOM {
			oldBody = oldBody[3:]
		}
		oldLines = countTextLines(strings.ReplaceAll(string(oldBody), "\r\n", "\n"))
	}
	newLines := countTextLines(strings.ReplaceAll(cleanNew, "\r\n", "\n"))
	noOp := existed && bytes.Equal(origBytes, []byte(newText))

	return plannedWrite{
		targetPath:    targetPath,
		relPath:       relPath,
		existed:       existed,
		originalBytes: origBytes,
		originalMode:  origMode,
		newBytes:      []byte(newText),
		hunkCount:     1,
		lineDelta:     newLines - oldLines,
		created:       !existed,
		noOp:          noOp,
	}, nil
}

func planFileHunks(targetPath, relPath string, hunks []EditHunk) (plannedWrite, []string) {
	lst, err := os.Lstat(targetPath)
	if err != nil {
		if os.IsNotExist(err) {
			return plannedWrite{}, []string{fmt.Sprintf("%s: file does not exist (use 'create' to create a new file)", relPath)}
		}
		return plannedWrite{}, []string{fmt.Sprintf("%s: %v", relPath, err)}
	}
	if lst.Mode()&os.ModeSymlink != 0 {
		return plannedWrite{}, []string{fmt.Sprintf("%s: refusing to modify symlink", relPath)}
	}
	if lst.IsDir() || !lst.Mode().IsRegular() {
		return plannedWrite{}, []string{fmt.Sprintf("%s: not a regular file", relPath)}
	}
	if lst.Size() > maxEditFileBytes {
		return plannedWrite{}, []string{fmt.Sprintf("%s: file exceeds maximum editable size (%d bytes)", relPath, maxEditFileBytes)}
	}

	origBytes, err := os.ReadFile(targetPath)
	if err != nil {
		return plannedWrite{}, []string{fmt.Sprintf("%s: %v", relPath, err)}
	}
	if enc := detectUTF16BOM(origBytes); enc != "" {
		return plannedWrite{}, []string{fmt.Sprintf("%s: %s encoded file is not supported (convert to UTF-8 first)", relPath, enc)}
	}
	if isBinaryBytes(origBytes) {
		return plannedWrite{}, []string{fmt.Sprintf("%s: binary file cannot be edited as text", relPath)}
	}
	if !utf8.Valid(origBytes) {
		return plannedWrite{}, []string{fmt.Sprintf("%s: file contains invalid UTF-8 bytes", relPath)}
	}

	hadBOM := hasUTF8BOM(origBytes)
	rawBody := origBytes
	if hadBOM {
		rawBody = rawBody[3:]
	}
	rawStr := string(rawBody)
	defaultEOL := detectDominantEOL(rawStr)
	normContent := strings.ReplaceAll(rawStr, "\r\n", "\n")

	lineStarts := computeLineStarts(normContent)
	if len(normContent) > 0 && lineStarts[len(lineStarts)-1] == len(normContent) {
		lineStarts = lineStarts[:len(lineStarts)-1]
	}

	var spans []matchSpan
	var shifted []string
	var errs []string

	for idx, hunk := range hunks {
		if hunk.Target == "" {
			errs = append(errs, fmt.Sprintf("%s hunk #%d: 'target' must be non-empty", relPath, idx+1))
			continue
		}
		if !utf8.ValidString(hunk.Target) || !utf8.ValidString(hunk.Replacement) || strings.ContainsRune(hunk.Target, 0) || strings.ContainsRune(hunk.Replacement, 0) {
			errs = append(errs, fmt.Sprintf("%s hunk #%d: target and replacement must be valid UTF-8 without NUL bytes", relPath, idx+1))
			continue
		}
		if hunk.StartLine < 0 || hunk.EndLine < 0 {
			errs = append(errs, fmt.Sprintf("%s hunk #%d: line bounds must be >= 1 when specified", relPath, idx+1))
			continue
		}
		if hunk.StartLine > 0 && hunk.EndLine > 0 && hunk.EndLine < hunk.StartLine {
			errs = append(errs, fmt.Sprintf("%s hunk #%d: start_line (%d) > end_line (%d)", relPath, idx+1, hunk.StartLine, hunk.EndLine))
			continue
		}

		normTarget := strings.ReplaceAll(hunk.Target, "\r\n", "\n")
		normRepl := strings.ReplaceAll(hunk.Replacement, "\r\n", "\n")

		winStart, winEnd := lineWindowOffsets(normContent, lineStarts, hunk.StartLine, hunk.EndLine)
		found := findSubstringOffsets(normContent, normTarget, winStart, winEnd)

		if len(found) == 0 {
			hasBounds := hunk.StartLine > 0 || hunk.EndLine > 0
			if hasBounds {
				globalHits := findSubstringOffsets(normContent, normTarget, 0, len(normContent))
				if !hunk.ReplaceAll && len(globalHits) == 1 {
					hitOff := globalHits[0]
					mStart := offsetToLine(lineStarts, hitOff)
					mEndOff := hitOff
					if len(normTarget) > 0 {
						mEndOff = hitOff + len(normTarget) - 1
					}
					mEnd := offsetToLine(lineStarts, mEndOff)
					reqStart := max(1, hunk.StartLine)
					reqEnd := hunk.EndLine
					if reqEnd <= 0 {
						reqEnd = max(reqStart, len(lineStarts))
					}
					drift := 0
					if mEnd < reqStart {
						drift = reqStart - mEnd
					} else if mStart > reqEnd {
						drift = mStart - reqEnd
					}
					if drift <= maxDriftRecoveryLines {
						shifted = append(shifted, fmt.Sprintf("L%d-%d->L%d-%d", reqStart, reqEnd, mStart, mEnd))
						spans = append(spans, matchSpan{
							start:       hitOff,
							end:         hitOff + len(normTarget),
							replacement: normRepl,
							hunkIdx:     idx,
						})
						continue
					}
				}
			}

			rangeDesc := ""
			if hunk.StartLine > 0 || hunk.EndLine > 0 {
				s := max(1, hunk.StartLine)
				e := hunk.EndLine
				if e <= 0 {
					e = len(lineStarts)
				}
				rangeDesc = fmt.Sprintf(" within lines %d-%d", s, e)
			}
			snippet := buildClosest20LineSnippet(normContent, normTarget, hunk.StartLine, hunk.EndLine)
			errs = append(errs, fmt.Sprintf("%s hunk #%d: target text not found%s.%s", relPath, idx+1, rangeDesc, snippet))
			continue
		}

		if len(found) > 1 && !hunk.ReplaceAll {
			var locs []string
			for _, off := range found[:min(len(found), 8)] {
				locs = append(locs, fmt.Sprintf("L%d", offsetToLine(lineStarts, off)))
			}
			errs = append(errs, fmt.Sprintf("%s hunk #%d: target matched %d times (%s); narrow start_line/end_line, add context, or set replace_all: true", relPath, idx+1, len(found), strings.Join(locs, ", ")))
			continue
		}

		for _, off := range found {
			spans = append(spans, matchSpan{
				start:       off,
				end:         off + len(normTarget),
				replacement: normRepl,
				hunkIdx:     idx,
			})
		}
	}

	if len(errs) > 0 {
		return plannedWrite{}, errs
	}

	slices.SortFunc(spans, func(a, b matchSpan) int {
		if a.start != b.start {
			return a.start - b.start
		}
		return a.end - b.end
	})
	for i := 1; i < len(spans); i++ {
		prev, cur := spans[i-1], spans[i]
		if cur.start < prev.end {
			ln := offsetToLine(lineStarts, cur.start)
			errs = append(errs, fmt.Sprintf("%s: hunk #%d and hunk #%d overlap near line %d; merge overlapping hunks into a single hunk", relPath, prev.hunkIdx+1, cur.hunkIdx+1, ln))
		}
	}
	if len(errs) > 0 {
		return plannedWrite{}, errs
	}

	updatedRaw := applySpansPreservingEOL(rawStr, len(normContent), spans, defaultEOL)
	var outBuf bytes.Buffer
	if hadBOM {
		outBuf.WriteString("\xef\xbb\xbf")
	}
	outBuf.WriteString(updatedRaw)
	newBytes := outBuf.Bytes()

	oldLines := countTextLines(normContent)
	newNorm := strings.ReplaceAll(updatedRaw, "\r\n", "\n")
	newLines := countTextLines(newNorm)

	return plannedWrite{
		targetPath:    targetPath,
		relPath:       relPath,
		existed:       true,
		originalBytes: origBytes,
		originalMode:  lst.Mode().Perm(),
		newBytes:      newBytes,
		hunkCount:     len(spans),
		lineDelta:     newLines - oldLines,
		created:       false,
		noOp:          bytes.Equal(origBytes, newBytes),
		shifted:       shifted,
	}, nil
}

func commitPlansAtomically(plans []plannedWrite) error {
	var written []plannedWrite
	var createdDirs []string
	createdDirSet := map[string]bool{}

	rollback := func() {
		for i := len(written) - 1; i >= 0; i-- {
			item := written[i]
			if item.existed {
				_ = os.WriteFile(item.targetPath, item.originalBytes, item.originalMode)
				if runtime.GOOS != "windows" {
					_ = os.Chmod(item.targetPath, item.originalMode)
				}
			} else {
				_ = os.Remove(item.targetPath)
			}
		}
		for i := len(createdDirs) - 1; i >= 0; i-- {
			_ = os.Remove(createdDirs[i])
		}
	}

	writeIdx := 0
	for _, p := range plans {
		if p.noOp {
			continue
		}
		if testCommitFaultHook != nil {
			if err := testCommitFaultHook(p.relPath, writeIdx); err != nil {
				rollback()
				return err
			}
		}
		writeIdx++

		dir := filepath.Dir(p.targetPath)
		for _, missing := range collectMissingDirs(dir) {
			if !createdDirSet[missing] {
				createdDirSet[missing] = true
				createdDirs = append(createdDirs, missing)
			}
		}
		if err := os.MkdirAll(dir, 0o755); err != nil {
			rollback()
			return err
		}

		mode := p.originalMode
		if mode == 0 {
			mode = 0o644
		}
		tmpName := fmt.Sprintf(".aide-edit-%d-%d.tmp", os.Getpid(), time.Now().UnixNano())
		tmpPath := filepath.Join(dir, tmpName)
		if err := os.WriteFile(tmpPath, p.newBytes, mode); err != nil {
			_ = os.Remove(tmpPath)
			rollback()
			return err
		}
		if runtime.GOOS != "windows" && p.existed {
			_ = os.Chmod(tmpPath, mode)
		}
		if err := os.Rename(tmpPath, p.targetPath); err != nil {
			_ = os.Remove(tmpPath)
			// Fallback direct write (e.g. Windows file-locking edge cases), still tracking rollback.
			written = append(written, p)
			if werr := os.WriteFile(p.targetPath, p.newBytes, mode); werr != nil {
				rollback()
				return werr
			}
			if runtime.GOOS != "windows" && p.existed {
				_ = os.Chmod(p.targetPath, mode)
			}
			continue
		}
		written = append(written, p)
	}
	return nil
}

func collectMissingDirs(dir string) []string {
	var missing []string
	cur := filepath.Clean(dir)
	for {
		if _, err := os.Lstat(cur); err == nil {
			break
		} else if !os.IsNotExist(err) {
			break
		}
		missing = append(missing, cur)
		parent := filepath.Dir(cur)
		if parent == cur {
			break
		}
		cur = parent
	}
	slices.Reverse(missing)
	return missing
}

func runVerifyCommand(ctx context.Context, workRoot, command string, timeout time.Duration) (header, output string, failed bool) {
	runCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	start := time.Now()
	var buf headTail
	env := append(sanitizedChildEnv(), "PAGER=cat", "CI=1")
	err := runVerifyShell(runCtx, workRoot, command, env, &buf)
	elapsedMs := time.Since(start).Milliseconds()
	rawText := strings.TrimRight(buf.String(), "\r\n")
	if rawText == "" {
		rawText = "(no output)"
	}

	if errors.Is(runCtx.Err(), context.DeadlineExceeded) {
		return fmt.Sprintf("Verify [TIMEOUT after %dms] `%s`:", elapsedMs, command), rawText, true
	}
	if err != nil {
		exitCode := 1
		var exitErr *exec.ExitError
		if errors.As(err, &exitErr) {
			exitCode = exitErr.ExitCode()
		}
		return fmt.Sprintf("Verify [FAIL (exit %d) in %dms] `%s`:", exitCode, elapsedMs, command), rawText, true
	}
	return fmt.Sprintf("Verify [PASS in %dms] `%s`:", elapsedMs, command), rawText, false
}

// headTail keeps the first and the last verifyKeep bytes written to it: a
// verify command may print for its whole timeout, and only that much of
// its output is shown or spilled (工单 #239 I-L10).
type headTail struct {
	head, tail []byte
	dropped    int
}

const verifyKeep = MaxSpillBytes / 2

func (h *headTail) Write(p []byte) (int, error) {
	n := len(p)
	k := min(verifyKeep-len(h.head), len(p))
	h.head = append(h.head, p[:k]...)
	h.tail = append(h.tail, p[k:]...)
	if len(h.tail) > 2*verifyKeep {
		cut := len(h.tail) - verifyKeep
		h.dropped += cut
		h.tail = append(h.tail[:0], h.tail[cut:]...)
	}
	return n, nil
}

func (h *headTail) String() string {
	if h.dropped == 0 {
		return string(h.head) + string(h.tail)
	}
	return fmt.Sprintf("%s\n... [%d bytes of output omitted] ...\n%s", h.head, h.dropped, h.tail)
}

func formatValidationFailure(errs []string) error {
	full := "Validation failed (0 files modified):\n- " + strings.Join(errs, "\n- ")
	slim := SlimToolOutput(full, SlimOptions{MaxBytes: MaxInlineBytes, IsError: true})
	return errors.New(slim.Text)
}

func hasUTF8BOM(b []byte) bool {
	return len(b) >= 3 && b[0] == 0xef && b[1] == 0xbb && b[2] == 0xbf
}

func detectDominantEOL(raw string) string {
	crlf := 0
	lf := 0
	for i := 0; i < len(raw); i++ {
		if raw[i] == '\n' {
			if i > 0 && raw[i-1] == '\r' {
				crlf++
			} else {
				lf++
			}
		}
	}
	if crlf > lf {
		return "\r\n"
	}
	return "\n"
}

func computeLineStarts(norm string) []int {
	starts := []int{0}
	for i := 0; i < len(norm); i++ {
		if norm[i] == '\n' {
			starts = append(starts, i+1)
		}
	}
	return starts
}

func offsetToLine(lineStarts []int, offset int) int {
	lo, hi := 0, len(lineStarts)-1
	for lo <= hi {
		mid := (lo + hi) / 2
		if lineStarts[mid] <= offset {
			lo = mid + 1
		} else {
			hi = mid - 1
		}
	}
	return max(1, hi+1)
}

func lineWindowOffsets(norm string, lineStarts []int, startLine, endLine int) (int, int) {
	total := len(lineStarts)
	if total == 0 {
		return 0, len(norm)
	}
	sLine := 1
	if startLine > 0 {
		sLine = startLine
	}
	if startLine > 0 && sLine > total {
		return len(norm), len(norm)
	}
	eLine := total
	if endLine > 0 && endLine < total {
		eLine = endLine
	}
	wStart := lineStarts[sLine-1]
	wEnd := len(norm)
	if eLine < total {
		wEnd = lineStarts[eLine]
	}
	return wStart, wEnd
}

func findSubstringOffsets(text, target string, winStart, winEnd int) []int {
	if target == "" || winStart > winEnd || len(target) > winEnd-winStart {
		return nil
	}
	var out []int
	pos := winStart
	for pos <= winEnd-len(target) {
		idx := strings.Index(text[pos:winEnd], target)
		if idx < 0 {
			break
		}
		abs := pos + idx
		out = append(out, abs)
		pos = abs + max(1, len(target))
	}
	return out
}

func applySpansPreservingEOL(rawContent string, normLen int, spans []matchSpan, fallbackEOL string) string {
	normToRaw := make([]int, normLen+1)
	normIdx := 0
	for rawIdx := 0; rawIdx < len(rawContent); rawIdx++ {
		if rawContent[rawIdx] == '\r' && rawIdx+1 < len(rawContent) && rawContent[rawIdx+1] == '\n' {
			normToRaw[normIdx] = rawIdx
			normIdx++
			rawIdx++
		} else {
			normToRaw[normIdx] = rawIdx
			normIdx++
		}
	}
	normToRaw[normIdx] = len(rawContent)

	var b strings.Builder
	rawCursor := 0
	for _, sp := range spans {
		rStart := normToRaw[sp.start]
		rEnd := normToRaw[sp.end]
		b.WriteString(rawContent[rawCursor:rStart])
		localEOL := detectSpanLocalEOL(rawContent, rStart, rEnd, fallbackEOL)
		if localEOL == "\r\n" {
			b.WriteString(strings.ReplaceAll(sp.replacement, "\n", "\r\n"))
		} else {
			b.WriteString(sp.replacement)
		}
		rawCursor = rEnd
	}
	b.WriteString(rawContent[rawCursor:])
	return b.String()
}

func detectSpanLocalEOL(raw string, rStart, rEnd int, fallbackEOL string) string {
	crlf, lf := 0, 0
	for i := rStart; i < rEnd; i++ {
		if raw[i] == '\n' {
			if i > rStart && raw[i-1] == '\r' {
				crlf++
			} else {
				lf++
			}
		}
	}
	if crlf > lf {
		return "\r\n"
	}
	if lf > crlf {
		return "\n"
	}
	for i := rEnd; i < len(raw); i++ {
		if raw[i] == '\n' {
			if i > 0 && raw[i-1] == '\r' {
				return "\r\n"
			}
			return "\n"
		}
	}
	for i := rStart - 1; i >= 0; i-- {
		if raw[i] == '\n' {
			if i > 0 && raw[i-1] == '\r' {
				return "\r\n"
			}
			return "\n"
		}
	}
	return fallbackEOL
}

func countTextLines(norm string) int {
	if norm == "" {
		return 0
	}
	s := strings.TrimSuffix(norm, "\n")
	if s == "" {
		return 1
	}
	return strings.Count(s, "\n") + 1
}

// buildClosest20LineSnippet locates the closest matching region in normContent
// (or falls back to the requested line window / file start) and formats up to
// 20 1-based numbered lines so the caller can fix the hunk without an extra read.
func buildClosest20LineSnippet(normContent, normTarget string, startLine, endLine int) string {
	if normContent == "" {
		return " (file is empty)"
	}
	fileLines := strings.Split(normContent, "\n")
	if len(fileLines) > 1 && fileLines[len(fileLines)-1] == "" {
		fileLines = fileLines[:len(fileLines)-1]
	}
	if len(fileLines) == 0 {
		return " (file is empty)"
	}

	var targetLines []string
	for _, l := range strings.Split(normTarget, "\n") {
		if t := strings.TrimSpace(l); t != "" {
			targetLines = append(targetLines, t)
		}
	}

	bestIdx := -1
	var bestScore float64

	if len(targetLines) > 0 {
		targetTokens := make([]map[string]bool, len(targetLines))
		for i, tl := range targetLines {
			m := map[string]bool{}
			for _, tok := range extractAnchorTokens(tl) {
				m[tok] = true
			}
			targetTokens[i] = m
		}

		trimmedFile := make([]string, len(fileLines))
		for i, fl := range fileLines {
			trimmedFile[i] = strings.TrimSpace(fl)
		}

		for cand := 0; cand < len(trimmedFile); cand++ {
			if trimmedFile[cand] == "" {
				continue
			}
			score := 0.0
			limit := min(len(targetLines), 8)
			for k := 0; k < limit && cand+k < len(trimmedFile); k++ {
				fl := trimmedFile[cand+k]
				tl := targetLines[k]
				if fl == "" || tl == "" {
					continue
				}
				if fl == tl {
					score += 8.0
					continue
				}
				if len(tl) >= 6 && (strings.Contains(fl, tl) || strings.Contains(tl, fl)) {
					score += 5.0
					continue
				}
				tset := targetTokens[k]
				if len(tset) > 0 {
					hits := 0
					for _, tok := range extractAnchorTokens(fl) {
						if tset[tok] {
							hits++
						}
					}
					if hits > 0 {
						score += 3.0 * float64(hits) / float64(len(tset))
					}
				}
			}
			if score > bestScore {
				bestScore = score
				bestIdx = cand
			}
		}
	}

	var fromLine int
	label := "Closest region"
	if bestIdx >= 0 && bestScore >= 1.5 {
		fromLine = max(1, bestIdx+1-3)
	} else if startLine > 0 {
		fromLine = max(1, min(len(fileLines), startLine)-2)
		label = "Nearby region"
	} else if endLine > 0 {
		fromLine = max(1, min(len(fileLines), endLine)-closestSnippetLines+1)
		label = "Nearby region"
	} else {
		fromLine = 1
		label = "File preview"
	}
	toLine := min(len(fileLines), fromLine+closestSnippetLines-1)
	if toLine-fromLine+1 < closestSnippetLines && fromLine > 1 {
		fromLine = max(1, toLine-closestSnippetLines+1)
	}

	var rows []string
	for ln := fromLine; ln <= toLine; ln++ {
		txt := fileLines[ln-1]
		if len(txt) > 160 {
			txt = sliceUTF8Head(txt, 157) + "..."
		}
		rows = append(rows, fmt.Sprintf("    %d: %s", ln, txt))
	}
	return fmt.Sprintf("\n  %s (lines %d-%d):\n%s", label, fromLine, toLine, strings.Join(rows, "\n"))
}

func extractAnchorTokens(s string) []string {
	if toks := tokenExtractRE.FindAllString(s, -1); len(toks) > 0 {
		return toks
	}
	var out []string
	for _, f := range strings.Fields(s) {
		if len(f) >= 2 {
			out = append(out, f)
		}
	}
	return out
}
