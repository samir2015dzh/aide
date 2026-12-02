package agyapp

import (
	"encoding/json"
	"io"
	"os"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

const (
	defaultSearchLimit      = 40
	maxSearchLimit          = 200
	defaultMaxPerSession    = 5
	snippetMaxRunes         = 200
	transcriptPrefilterCapB = 8 << 20
	transcriptTailReadB     = 4 << 20
)

var codeFenceRE = regexp.MustCompile("(?s)```[^\\n]*\\n(.*?)```")

type candidateChunk struct {
	kind string // "prompt", "response", "code", "command", "output"
	text string
}

// SearchArchive searches across local Antigravity archive conversations in
// folders (both transcript*.jsonl and conversations/*.db), returning up to
// limit hits with 200-char snippets, match offsets, Turn, StepIndex, and
// EventSeq for direct turn navigation (ticket #208; ported from agy-powertools
// lib/transcript-search.mjs).
func SearchArchive(
	folders []string,
	query, scope string,
	limit int,
	excludeIDs map[string]bool,
) []*machinev1.AntigravitySearchHit {
	cleanQ := collapseSpaces(query)
	if cleanQ == "" {
		return nil
	}
	normScope := normalizeSearchScope(scope)
	if limit <= 0 {
		limit = defaultSearchLimit
	} else if limit > maxSearchLimit {
		limit = maxSearchLimit
	}

	byID := map[string]*files{}
	for _, folder := range folders {
		for id, f := range find(folder) {
			if excludeIDs[id] {
				continue
			}
			cur := byID[id]
			if cur == nil {
				cp := *f
				byID[id] = &cp
				continue
			}
			if cur.db == "" && f.db != "" {
				cur.db = f.db
			}
			if cur.pb == "" && f.pb != "" {
				cur.pb = f.pb
			}
			if cur.transcript == "" && f.transcript != "" {
				cur.transcript = f.transcript
			}
			if cur.annotation == "" && f.annotation != "" {
				cur.annotation = f.annotation
			}
		}
	}
	if len(byID) == 0 {
		return nil
	}

	type archiveEntry struct {
		id  string
		f   *files
		mod time.Time
	}
	entries := make([]archiveEntry, 0, len(byID))
	for id, f := range byID {
		if f.db == "" && f.transcript == "" {
			continue
		}
		entries = append(entries, archiveEntry{id: id, f: f, mod: modified(f)})
	}
	slices.SortFunc(entries, func(a, b archiveEntry) int {
		if c := b.mod.Compare(a.mod); c != 0 {
			return c
		}
		return strings.Compare(a.id, b.id)
	})

	qRunesLower := toLowerRunes(cleanQ)
	qBytesLower := []byte(strings.ToLower(cleanQ))
	isASCIIQuery := isBytesASCII(qBytesLower)

	var hits []*machinev1.AntigravitySearchHit
	perConvCap := max(8, min(limit, 20))

	for _, ent := range entries {
		if len(hits) >= limit {
			break
		}
		// Fast raw-file case-insensitive substring prefilter when transcript is the sole source
		// (or before parsing an uncached transcript).
		if ent.f.db == "" && ent.f.transcript != "" {
			if !transcriptMayContainQuery(ent.f.transcript, cleanQ, qBytesLower, isASCIIQuery) {
				continue
			}
		}

		c := read(ent.id, ent.f)
		if c.source == "" || len(c.items) == 0 {
			continue
		}

		convHits := searchConvItems(c, qRunesLower, normScope, perConvCap)
		for _, h := range convHits {
			hits = append(hits, h)
			if len(hits) >= limit {
				break
			}
		}
	}

	return hits
}

func searchConvItems(c *conv, qRunesLower []rune, scope string, maxHits int) []*machinev1.AntigravitySearchHit {
	wantText := scope == "all" || scope == "text"
	wantCode := scope == "all" || scope == "code"

	var convHits []*machinev1.AntigravitySearchHit
	var curTurn uint32

	for idx, it := range c.items {
		seq := uint64(idx + 1)
		if it.kind == "user" {
			curTurn++
		}
		effTurn := curTurn
		if effTurn == 0 {
			effTurn = 1
		}

		candidates := candidatesFromConvItem(it, wantText, wantCode)
		for _, cand := range candidates {
			snip, mIdx, mLen, ok := buildSearchSnippet(cand.text, qRunesLower, snippetMaxRunes)
			if !ok {
				continue
			}
			ts := it.at
			if ts.IsZero() {
				ts = c.modified
			}
			hit := &machinev1.AntigravitySearchHit{
				SessionId:    c.id,
				IsAppSession: true,
				Title:        c.title,
				Turn:         effTurn,
				EventSeq:     seq,
				StepIndex:    uint32(max(0, it.stepIdx)),
				Kind:         cand.kind,
				Snippet:      snip,
				MatchIndex:   mIdx,
				MatchLength:  mLen,
				Cwd:          c.cwd,
			}
			if !ts.IsZero() {
				hit.Timestamp = timestamppb.New(ts)
			}
			convHits = append(convHits, hit)
			// At most one hit per item (preferring specific code/command block over surrounding prose).
			break
		}
	}

	if len(convHits) == 0 {
		return nil
	}
	if len(convHits) > maxHits {
		convHits = convHits[len(convHits)-maxHits:]
	}
	slices.Reverse(convHits)
	return convHits
}

func candidatesFromConvItem(it convItem, wantText, wantCode bool) []candidateChunk {
	var out []candidateChunk
	switch it.kind {
	case "user":
		if wantCode {
			for _, block := range extractFencedBlocks(it.text) {
				out = append(out, candidateChunk{kind: "code", text: block})
			}
		}
		if wantText && it.text != "" {
			out = append(out, candidateChunk{kind: "prompt", text: it.text})
		}

	case "agent":
		if wantCode {
			for _, block := range extractFencedBlocks(it.text) {
				out = append(out, candidateChunk{kind: "code", text: block})
			}
		}
		if wantText && it.text != "" {
			out = append(out, candidateChunk{kind: "response", text: it.text})
		}

	case "tool_call":
		if wantCode && it.toolCall != nil {
			if cmd := extractToolCommandText(it.toolCall); cmd != "" {
				out = append(out, candidateChunk{kind: "command", text: cmd})
			}
		}

	case "tool_result":
		if wantCode && it.toolResult != nil {
			raw := it.text
			if raw == "" {
				raw = it.toolResult.Summary
			}
			if idx := strings.Index(raw, "Command output:"); idx >= 0 {
				raw = raw[idx+len("Command output:"):]
			}
			if idx := strings.Index(raw, "\nOutput:\n"); idx >= 0 {
				raw = raw[idx+len("\nOutput:\n"):]
			}
			raw = strings.TrimSpace(raw)
			if raw != "" {
				out = append(out, candidateChunk{kind: "output", text: raw})
			}
		}
	}
	return out
}

// SearchSessionEvents searches an Aide-managed Antigravity session's event log,
// returning up to maxPerSession hits with Turn and EventSeq for UI jump-to-turn.
func SearchSessionEvents(
	s *sessionv1.Session,
	events []*sessionv1.SessionEvent,
	query, scope string,
	maxPerSession int,
) []*machinev1.AntigravitySearchHit {
	cleanQ := collapseSpaces(query)
	if cleanQ == "" || len(events) == 0 {
		return nil
	}
	normScope := normalizeSearchScope(scope)
	wantText := normScope == "all" || normScope == "text"
	wantCode := normScope == "all" || normScope == "code"
	if maxPerSession <= 0 {
		maxPerSession = defaultMaxPerSession
	}

	qRunesLower := toLowerRunes(cleanQ)
	sessID := s.GetSessionId()
	title := s.GetTitle()

	var allHits []*machinev1.AntigravitySearchHit
	var curTurn uint32

	for _, ev := range events {
		if ev == nil {
			continue
		}
		var candidates []candidateChunk
		switch k := ev.Kind.(type) {
		case *sessionv1.SessionEvent_TurnStarted:
			if t := k.TurnStarted.GetTurn(); t > 0 {
				curTurn = t
			}
			continue
		case *sessionv1.SessionEvent_UserMessage:
			curTurn++
			txt := k.UserMessage.GetText()
			if wantCode {
				for _, b := range extractFencedBlocks(txt) {
					candidates = append(candidates, candidateChunk{kind: "code", text: b})
				}
			}
			if wantText && txt != "" {
				candidates = append(candidates, candidateChunk{kind: "prompt", text: txt})
			}
		case *sessionv1.SessionEvent_AgentMessage:
			txt := k.AgentMessage.GetText()
			if wantCode {
				for _, b := range extractFencedBlocks(txt) {
					candidates = append(candidates, candidateChunk{kind: "code", text: b})
				}
			}
			if wantText && txt != "" {
				candidates = append(candidates, candidateChunk{kind: "response", text: txt})
			}
		case *sessionv1.SessionEvent_ToolCall:
			if wantCode && k.ToolCall != nil {
				if cmd := extractToolCommandText(k.ToolCall); cmd != "" {
					candidates = append(candidates, candidateChunk{kind: "command", text: cmd})
				}
			}
		case *sessionv1.SessionEvent_ToolResult:
			if wantCode && k.ToolResult != nil {
				txt := strings.TrimSpace(k.ToolResult.GetSummary())
				if txt != "" {
					candidates = append(candidates, candidateChunk{kind: "output", text: txt})
				}
			}
		default:
			continue
		}

		effTurn := curTurn
		if effTurn == 0 {
			effTurn = 1
		}
		for _, cand := range candidates {
			snip, mIdx, mLen, ok := buildSearchSnippet(cand.text, qRunesLower, snippetMaxRunes)
			if !ok {
				continue
			}
			hit := &machinev1.AntigravitySearchHit{
				SessionId:    sessID,
				IsAppSession: false,
				Title:        title,
				Turn:         effTurn,
				EventSeq:     ev.Seq,
				Kind:         cand.kind,
				Snippet:      snip,
				MatchIndex:   mIdx,
				MatchLength:  mLen,
			}
			if ev.Ts != nil {
				hit.Timestamp = ev.Ts
			} else if s.GetUpdatedAt() != nil {
				hit.Timestamp = s.GetUpdatedAt()
			}
			allHits = append(allHits, hit)
			break
		}
	}

	if len(allHits) == 0 {
		return nil
	}
	if len(allHits) > maxPerSession {
		allHits = allHits[len(allHits)-maxPerSession:]
	}
	slices.Reverse(allHits)
	return allHits
}

func normalizeSearchScope(scope string) string {
	switch strings.ToLower(strings.TrimSpace(scope)) {
	case "text":
		return "text"
	case "code":
		return "code"
	default:
		return "all"
	}
}

func extractFencedBlocks(text string) []string {
	if !strings.Contains(text, "```") {
		return nil
	}
	ms := codeFenceRE.FindAllStringSubmatch(text, -1)
	if len(ms) == 0 {
		return nil
	}
	var out []string
	for _, m := range ms {
		if b := strings.TrimSpace(m[1]); b != "" {
			out = append(out, b)
		}
	}
	return out
}

func extractToolCommandText(tc *sessionv1.ToolCall) string {
	nameLower := strings.ToLower(tc.GetName())
	isShell := tc.GetKind() == "shell" ||
		strings.Contains(nameLower, "run_command") ||
		strings.Contains(nameLower, "exec") ||
		strings.Contains(nameLower, "bash") ||
		strings.Contains(nameLower, "shell")
	if !isShell {
		return ""
	}
	sum := strings.TrimSpace(tc.GetSummary())
	if strings.HasPrefix(sum, "{") {
		var m map[string]any
		if json.Unmarshal([]byte(sum), &m) == nil {
			for _, k := range []string{"CommandLine", "command", "cmd"} {
				if v, ok := m[k].(string); ok && strings.TrimSpace(v) != "" {
					s := strings.TrimSpace(v)
					if strings.HasPrefix(s, `"`) {
						var unq string
						if json.Unmarshal([]byte(s), &unq) == nil {
							s = unq
						}
					}
					return strings.TrimSpace(s)
				}
			}
		}
	}
	if sum != "" && !strings.HasPrefix(sum, "{") {
		return sum
	}
	return strings.TrimSpace(tc.GetTitle())
}

func wordCanBeJSONEscaped(w string) bool {
	for i := 0; i < len(w); i++ {
		c := w[i]
		if c < 0x20 || c >= 0x80 || c == '"' || c == '\\' || c == '<' || c == '>' || c == '&' {
			return true
		}
	}
	return false
}

func transcriptMayContainQuery(path, cleanQ string, qBytesLower []byte, isASCII bool) bool {
	// Skip prefilter rejection for tokens that JSON encoding may escape
	// (quotes, backslashes, HTML chars, non-ASCII \uXXXX).
	var safeWords [][]byte
	maxWordLen := 0
	for _, w := range strings.Fields(cleanQ) {
		if wordCanBeJSONEscaped(w) {
			continue
		}
		wb := []byte(strings.ToLower(w))
		safeWords = append(safeWords, wb)
		if len(wb) > maxWordLen {
			maxWordLen = len(wb)
		}
	}
	if len(safeWords) == 0 {
		return true
	}
	f, err := os.Open(path)
	if err != nil {
		return false
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil || st.Size() == 0 {
		return false
	}
	found := make([]bool, len(safeWords))
	remaining := len(safeWords)
	checkChunk := func(data []byte) bool {
		for i, wb := range safeWords {
			if found[i] {
				continue
			}
			if bytesContainsASCIIFold(data, wb) {
				found[i] = true
				remaining--
				if remaining == 0 {
					return true
				}
			}
		}
		return false
	}
	const chunkSize = 256 << 10
	overlap := maxWordLen
	if overlap > chunkSize/2 {
		overlap = chunkSize / 2
	}
	buf := make([]byte, overlap+chunkSize)
	carry := 0
	for {
		n, rerr := f.Read(buf[carry:])
		if n > 0 {
			window := buf[:carry+n]
			if checkChunk(window) {
				return true
			}
			if overlap > 0 {
				if len(window) >= overlap {
					copy(buf[:overlap], window[len(window)-overlap:])
					carry = overlap
				} else {
					carry = len(window)
				}
			}
		}
		if rerr == io.EOF {
			break
		}
		if rerr != nil {
			return false
		}
	}
	return remaining == 0
}

func isBytesASCII(b []byte) bool {
	for _, c := range b {
		if c >= 0x80 {
			return false
		}
	}
	return true
}

func bytesContainsASCIIFold(haystack, needleLower []byte) bool {
	nLen := len(needleLower)
	if nLen == 0 {
		return true
	}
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
		ok := true
		for j := 1; j < nLen; j++ {
			hb := haystack[i+j]
			if hb >= 'A' && hb <= 'Z' {
				hb += 'a' - 'A'
			}
			if hb != needleLower[j] {
				ok = false
				break
			}
		}
		if ok {
			return true
		}
	}
	return false
}

func collapseSpaces(s string) string {
	return strings.Join(strings.Fields(s), " ")
}

func toLowerRunes(s string) []rune {
	rs := []rune(s)
	for i, r := range rs {
		rs[i] = unicode.ToLower(r)
	}
	return rs
}

// buildSearchSnippet collapses whitespace, locates qRunesLower case-insensitively,
// slices a <= maxRunes window, and returns UTF-16 code unit MatchIndex & MatchLength.
func buildSearchSnippet(source string, qRunesLower []rune, maxRunes int) (snippet string, matchIndex, matchLength uint32, ok bool) {
	clean := collapseSpaces(source)
	if clean == "" || len(qRunesLower) == 0 {
		return "", 0, 0, false
	}
	cleanRunes := []rune(clean)
	if len(cleanRunes) < len(qRunesLower) {
		return "", 0, 0, false
	}

	matchRune := -1
	maxStart := len(cleanRunes) - len(qRunesLower)
	firstQ := qRunesLower[0]
	for i := 0; i <= maxStart; i++ {
		if unicode.ToLower(cleanRunes[i]) != firstQ {
			continue
		}
		matched := true
		for k := 1; k < len(qRunesLower); k++ {
			if unicode.ToLower(cleanRunes[i+k]) != qRunesLower[k] {
				matched = false
				break
			}
		}
		if matched {
			matchRune = i
			break
		}
	}
	if matchRune < 0 {
		return "", 0, 0, false
	}

	qLen := len(qRunesLower)
	half := max(24, (maxRunes-qLen)/2)
	start := max(0, matchRune-half)
	end := min(len(cleanRunes), start+maxRunes)
	if end < matchRune+qLen {
		end = min(len(cleanRunes), matchRune+qLen)
	}
	if end-start < maxRunes && start > 0 {
		start = max(0, end-maxRunes)
	}

	prefix := ""
	if start > 0 {
		prefix = "…"
	}
	suffix := ""
	if end < len(cleanRunes) {
		suffix = "…"
	}

	before := string(cleanRunes[start:matchRune])
	matched := string(cleanRunes[matchRune : matchRune+qLen])
	after := string(cleanRunes[matchRune+qLen : end])

	snippet = prefix + before + matched + after + suffix
	matchIndex = utf16Units(prefix + before)
	matchLength = utf16Units(matched)
	return snippet, matchIndex, matchLength, true
}

func utf16Units(s string) uint32 {
	var n uint32
	for _, r := range s {
		if r > 0xffff {
			n += 2
		} else {
			n++
		}
	}
	return n
}
