// Package agyapp reads the conversations, telemetry, and transcripts the
// Antigravity app keeps on this computer (tickets #184, #207, #208, #214;
// docs/antigravity-sessions.md; reference implementations: agy-powertools
// lib/session-parser.mjs, lib/database.mjs, lib/context.mjs, lib/dashboard.mjs,
// lib/pricing.mjs, lib/transcript-search.mjs, and agy-dart
// context/lib/cache/profiles.js).
//
// Read only: it opens the app's files read-only and writes nothing, needs none
// of the app's credentials, and does not need the app running.
//
// The app keeps, under ~/.gemini/antigravity (and ~/.gemini/antigravity-cli):
//
//   - conversations/<id>.db: SQLite (WAL); steps (step_type 14 user, 15 reply,
//     23 compaction checkpoint), gen_metadata (ChatModelMetadata: model, token
//     usage, TTFT/streaming durations, context_window_metadata categories), and
//     trajectory_metadata_blob (workspace URI);
//   - annotations/<id>.pbtxt: protobuf text, with its title;
//   - brain/<id>/.system_generated/logs/transcript_full.jsonl (or
//     transcript.jsonl): JSONL steps including USER_INPUT, PLANNER_RESPONSE
//     (model, tokens, tool_calls), GENERIC tool outputs, and ERROR_MESSAGE;
//   - brain/<id>/{task.md,implementation_plan.md,walkthrough.md}: artifacts.
package agyapp

import (
	"bufio"
	"bytes"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"

	_ "modernc.org/sqlite"
)

// ErrNoSession: the app keeps no conversation by that id here.
var ErrNoSession = errors.New("the Antigravity app has no such conversation here")

// Folder is the app's folder for a home folder.
func Folder(home string) string { return filepath.Join(home, ".gemini", "antigravity") }

// FolderFor is the app's folder for a process with environment env: under
// GEMINI_HOME as there (as the ACP server's, internal/provider/acp), else
// under this process's home folder's .gemini; "" when there is none.
func FolderFor(env []string) string {
	dir := ""
	for _, e := range env {
		if v, ok := strings.CutPrefix(e, "GEMINI_HOME="); ok && v != "" {
			dir = v
		}
	}
	if dir == "" {
		home, err := os.UserHomeDir()
		if err != nil || home == "" {
			return ""
		}
		return Folder(home)
	}
	return filepath.Join(dir, "antigravity")
}

// FoldersFor returns the primary FolderFor(env) plus the sibling
// ~/.gemini/antigravity-cli directory (or ANTIGRAVITY_CLI_DATA_DIR) when it
// exists on disk.
func FoldersFor(env []string) []string {
	primary := FolderFor(env)
	if primary == "" {
		return nil
	}
	out := []string{primary}
	cliDir := ""
	for _, e := range env {
		if v, ok := strings.CutPrefix(e, "ANTIGRAVITY_CLI_DATA_DIR="); ok && strings.TrimSpace(v) != "" {
			cliDir = strings.TrimSpace(v)
		}
	}
	if cliDir == "" {
		cliDir = filepath.Join(filepath.Dir(primary), "antigravity-cli")
	}
	if st, err := os.Stat(cliDir); err == nil && st.IsDir() && !samePath(primary, cliDir) {
		out = append(out, cliDir)
	}
	return out
}

func samePath(a, b string) bool {
	ca, cb := filepath.Clean(a), filepath.Clean(b)
	if runtime.GOOS == "windows" {
		return strings.EqualFold(ca, cb)
	}
	return ca == cb
}

// Step types in conversations/<id>.db.
const (
	userInputStep       = 14
	plannerResponseStep = 15
	checkpointStep      = 23
)

// Verified Antigravity ChatModelMetadata model enum values (from agy-powertools
// lib/database.mjs).
var knownModelEnums = map[uint64]string{
	342:  "GPT-OSS 120B (Medium)",
	1016: "Gemini 3.1 Pro (High)",
	1026: "Claude Opus 4.6 (Thinking)",
	1035: "Claude Sonnet 4.6 (Thinking)",
	1071: "Gemini 3.6 Flash (High)",
	1132: "Gemini 3.5 Flash (High)",
	1298: "Gemini 3.7 Flash",
	1318: "Gemini 3.8 Flash",
	1319: "Gemini 3.8 Flash (Medium)",
	1320: "Gemini 3.8 Flash",
	1401: "Claude Opus 5.5 (Medium)",
	1402: "Claude Opus 5.5 (High)",
	1417: "Gemini 4 Argon (High)",
	1418: "Gemini 4 Argon (Medium)",
	1419: "Gemini 4 Argon (Low)",
	1427: "Gemini 4 Carbon (High)",
	1437: "Gemini 4 Carbon (Medium)",
	1525: "Gemini 4 Hydrogen (High)",
	1526: "Gemini 4 Hydrogen (Medium)",
	1528: "Gemini 4 Hydrogen (XHigh)",
	1530: "Gemini 4 Hydrogen (High)",
	1532: "Gemini 4 Neon (High)",
	1533: "Gemini 4 Neon (Medium)",
	1535: "Gemini 4 Neon (XHigh)",
	1537: "Orchestrator (Neon)",
	1668: "Orchestrator (Argon)",
	1669: "Gemini 4 Hydrogen (Orchestrator)",
}

// idRE: the app names a conversation's files by a UUID. Nothing else is
// taken for one (so an id never leaves the app's folders).
var idRE = regexp.MustCompile(`^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$`)

var transcriptNames = []string{"transcript_full.jsonl", "transcript.jsonl"}

// convItem is one parsed event in a conversation timeline.
type convItem struct {
	kind       string // "user", "agent", "tool_call", "tool_result", "error"
	text       string
	at         time.Time
	stepIdx    int
	hasStepIdx bool
	toolCall   *sessionv1.ToolCall
	toolResult *sessionv1.ToolResult
	errMsg     string
}

type rawCategoryChild struct {
	label  string
	tokens uint64
}

type rawCategoryGroup struct {
	key      string
	label    string
	tokens   uint64
	children []rawCategoryChild
}

type dbContextMeta struct {
	usedTokens uint64
	maxTokens  uint64
	categories []rawCategoryGroup
}

type dbGenRecord struct {
	idx                int
	executionID        string
	errText            string
	stepIndices        []int
	modelName          string
	modelEnum          uint64
	executionModelEnum uint64
	inputTokens        uint64
	cacheReadTokens    uint64
	cacheWriteTokens   uint64
	outputTokens       uint64
	thinkingTokens     uint64
	responseTokens     uint64
	requestID          string
	ttftMs             uint64
	hasTtft            bool
	streamingMs        uint64
	hasStreaming       bool
	context            *dbContextMeta
}

type dbStepTiming struct {
	created   time.Time
	viewable  time.Time
	finished  time.Time
	completed time.Time
	started   time.Time
}

type dbCompactionRecord struct {
	stepIdx       int
	active        bool
	summaryTokens uint64
	at            time.Time
}

type dbCheckpointUsage struct {
	stepIdx         int
	modelEnum       uint64
	modelName       string
	requestID       string
	at              time.Time
	durationMs      uint64
	hasDuration     bool
	inputTokens     uint64
	cacheReadTokens uint64
	outputTokens    uint64
	thinkingTokens  uint64
	isCompaction    bool
}

type dbParsed struct {
	items            []convItem
	cwd              string
	generations      []dbGenRecord
	stepTimes        map[int]dbStepTiming
	compactions      []dbCompactionRecord
	checkpointUsages []dbCheckpointUsage
}

type trPlannerStep struct {
	stepIdx          int
	hasStepIdx       bool
	at               time.Time
	model            string
	inputTokens      uint64
	cacheReadTokens  uint64
	cacheWriteTokens uint64
	outputTokens     uint64
	thinkingTokens   uint64
}

type trTurnRange struct {
	turnNum     int
	stepStart   int
	stepEnd     int
	startedAt   time.Time
	completedAt time.Time
	selectedMdl string
	steps       []trPlannerStep
}

type trParsed struct {
	items  []convItem
	turns  []trTurnRange
	cwd    string
	model  string
	errCnt uint32
}

// conv is one conversation as read and cached.
type conv struct {
	id, title, cwd string
	source, err    string
	model          string
	items          []convItem
	turns          uint32 // user + agent messages (compatible with #184)
	userTurns      uint32
	toolCalls      uint32
	errorCount     uint32
	modified       time.Time
	dbData         *dbParsed
	trData         *trParsed
}

// files are where one conversation's files are, those it has.
type files struct {
	db, pb, transcript, annotation string
}

// find lists the conversations in folder, by id.
func find(folder string) map[string]*files {
	out := map[string]*files{}
	if strings.TrimSpace(folder) == "" {
		return out
	}
	get := func(id string) *files {
		if out[id] == nil {
			out[id] = &files{}
		}
		return out[id]
	}
	for _, ext := range []string{".db", ".pb"} {
		ms, _ := filepath.Glob(filepath.Join(folder, "conversations", "*"+ext))
		for _, m := range ms {
			id := strings.TrimSuffix(filepath.Base(m), ext)
			if !idRE.MatchString(id) {
				continue
			}
			if ext == ".db" {
				get(id).db = m
			} else {
				get(id).pb = m
			}
		}
	}
	dirs, _ := os.ReadDir(filepath.Join(folder, "brain"))
	for _, d := range dirs {
		if !d.IsDir() || !idRE.MatchString(d.Name()) {
			continue
		}
		for _, name := range transcriptNames {
			p := filepath.Join(folder, "brain", d.Name(), ".system_generated", "logs", name)
			if st, err := os.Stat(p); err == nil && st.Mode().IsRegular() {
				get(d.Name()).transcript = p
				break
			}
		}
	}
	for id, f := range out {
		p := filepath.Join(folder, "annotations", id+".pbtxt")
		if st, err := os.Stat(p); err == nil && st.Mode().IsRegular() {
			f.annotation = p
		}
	}
	return out
}

// List is the app's conversations in folder, newest activity first.
func List(folder string) []*machinev1.AntigravitySession {
	var out []*machinev1.AntigravitySession
	for id, f := range find(folder) {
		out = append(out, summary(id, f))
	}
	sortSessions(out)
	return out
}

// ListFolders lists and deduplicates conversations across multiple archive
// folders (e.g. from FoldersFor), newest activity first.
func ListFolders(folders []string) []*machinev1.AntigravitySession {
	byID := map[string]*files{}
	for _, folder := range folders {
		for id, f := range find(folder) {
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
	var out []*machinev1.AntigravitySession
	for id, f := range byID {
		out = append(out, summary(id, f))
	}
	sortSessions(out)
	return out
}

func sortSessions(out []*machinev1.AntigravitySession) {
	slices.SortStableFunc(out, func(a, b *machinev1.AntigravitySession) int {
		if c := b.LastActivityAt.AsTime().Compare(a.LastActivityAt.AsTime()); c != 0 {
			return c
		}
		return strings.Compare(a.SessionId, b.SessionId)
	})
}

// Read is one of them and its conversation events, oldest first.
func Read(folder, id string) (*machinev1.AntigravitySession, []*sessionv1.SessionEvent, error) {
	s, evs, _, err := ReadDetailed(folder, id, time.Now())
	return s, evs, err
}

// ReadDetailed reads a conversation's metadata, full event stream (including
// merged tool calls, tool outputs, and error steps), and detailed session stats.
func ReadDetailed(folder, id string, now time.Time) (*machinev1.AntigravitySession, []*sessionv1.SessionEvent, *sessionv1.AntigravitySessionStats, error) {
	if !idRE.MatchString(id) {
		return nil, nil, nil, ErrNoSession
	}
	f := find(folder)[id]
	if f == nil {
		return nil, nil, nil, ErrNoSession
	}
	c := read(id, f)
	evs := buildSessionEvents(c)
	stats := buildArchiveStats(c, now)
	return describe(c), evs, stats, nil
}

// ReadFolders reads a conversation across multiple archive folders (such as
// FoldersFor(env)), merging .db and transcript files if split across folders.
func ReadFolders(folders []string, id string, now time.Time) (*machinev1.AntigravitySession, []*sessionv1.SessionEvent, *sessionv1.AntigravitySessionStats, error) {
	if !idRE.MatchString(id) {
		return nil, nil, nil, ErrNoSession
	}
	var merged *files
	for _, folder := range folders {
		f := find(folder)[id]
		if f == nil {
			continue
		}
		if merged == nil {
			cp := *f
			merged = &cp
			continue
		}
		if merged.db == "" && f.db != "" {
			merged.db = f.db
		}
		if merged.pb == "" && f.pb != "" {
			merged.pb = f.pb
		}
		if merged.transcript == "" && f.transcript != "" {
			merged.transcript = f.transcript
		}
		if merged.annotation == "" && f.annotation != "" {
			merged.annotation = f.annotation
		}
	}
	if merged == nil {
		return nil, nil, nil, ErrNoSession
	}
	c := read(id, merged)
	return describe(c), buildSessionEvents(c), buildArchiveStats(c, now), nil
}

// ReadBrainArtifacts safely reads brain/<id>/{task.md,implementation_plan.md,walkthrough.md}
// when id is a valid conversation UUID.
func ReadBrainArtifacts(folder, id string) (taskMd, planMd, walkthrough string) {
	if strings.TrimSpace(folder) == "" || !idRE.MatchString(id) {
		return "", "", ""
	}
	base := filepath.Join(folder, "brain", id)
	readOne := func(name string) string {
		p := filepath.Join(base, name)
		lst, err := os.Lstat(p)
		if err != nil || lst.Mode()&os.ModeSymlink != 0 || !lst.Mode().IsRegular() || lst.Size() > 1<<20 {
			return ""
		}
		b, err := os.ReadFile(p)
		if err != nil || !utf8.Valid(b) {
			return ""
		}
		return strings.TrimSpace(string(b))
	}
	return readOne("task.md"), readOne("implementation_plan.md"), readOne("walkthrough.md")
}

func buildSessionEvents(c *conv) []*sessionv1.SessionEvent {
	evs := make([]*sessionv1.SessionEvent, 0, len(c.items))
	for i, it := range c.items {
		ev := &sessionv1.SessionEvent{Seq: uint64(i + 1)}
		if !it.at.IsZero() {
			ev.Ts = timestamppb.New(it.at)
		}
		switch it.kind {
		case "user":
			ev.Kind = &sessionv1.SessionEvent_UserMessage{
				UserMessage: &sessionv1.UserMessage{Text: it.text},
			}
		case "agent":
			ev.Kind = &sessionv1.SessionEvent_AgentMessage{
				AgentMessage: &sessionv1.AgentMessage{Text: it.text},
			}
		case "tool_call":
			ev.Kind = &sessionv1.SessionEvent_ToolCall{
				ToolCall: it.toolCall,
			}
		case "tool_result":
			ev.Kind = &sessionv1.SessionEvent_ToolResult{
				ToolResult: it.toolResult,
			}
		case "error":
			ev.Kind = &sessionv1.SessionEvent_Error{
				Error: &sessionv1.ErrorEvent{Message: it.errMsg},
			}
		default:
			continue
		}
		evs = append(evs, ev)
	}
	for i, ev := range evs {
		ev.Seq = uint64(i + 1)
	}
	return evs
}

func describe(c *conv) *machinev1.AntigravitySession {
	s := &machinev1.AntigravitySession{
		SessionId:  c.id,
		Title:      c.title,
		Cwd:        c.cwd,
		Source:     c.source,
		Error:      c.err,
		Turns:      c.turns,
		Model:      c.model,
		ToolCalls:  c.toolCalls,
		ErrorCount: c.errorCount,
		UserTurns:  c.userTurns,
	}
	var first, last time.Time
	for _, it := range c.items {
		if it.at.IsZero() {
			continue
		}
		if first.IsZero() || it.at.Before(first) {
			first = it.at
		}
		if it.at.After(last) {
			last = it.at
		}
	}
	if last.IsZero() {
		last = c.modified
	}
	if first.IsZero() {
		first = last
	}
	if !first.IsZero() {
		s.CreatedAt = timestamppb.New(first)
	}
	if !last.IsZero() {
		s.LastActivityAt = timestamppb.New(last)
	}
	return s
}

// convs keeps what was read of conversations while their files stay as
// they were, up to about 8 MiB of their files; summaries keeps what List
// says of each (the owner's page lists them every 15 s), a few hundred
// bytes apiece. Bounded by count alone, the whole conversations of a
// middling archive pinned the heap near the daemon's limit, and over 512
// of them were all read again on each listing (工单 #239 I-04).
var (
	convs     = lru[*conv]{max: 8 << 20}
	summaries = lru[*machinev1.AntigravitySession]{max: 8192}
)

// lru keeps values by id while their stamp stays the same, those used
// least recently going first once their weights add up to more than max
// (the one put last is kept whatever its weight).
type lru[V any] struct {
	sync.Mutex
	m           map[string]*lruEntry[V]
	weight, max int64
	tick        uint64
}

type lruEntry[V any] struct {
	stamp  string
	v      V
	weight int64
	used   uint64
}

func (c *lru[V]) get(id, stamp string) (V, bool) {
	c.Lock()
	defer c.Unlock()
	e, ok := c.m[id]
	if !ok || e.stamp != stamp {
		var zero V
		return zero, false
	}
	c.tick++
	e.used = c.tick
	return e.v, true
}

func (c *lru[V]) put(id, stamp string, v V, weight int64) {
	c.Lock()
	defer c.Unlock()
	if c.m == nil {
		c.m = map[string]*lruEntry[V]{}
	}
	if old, ok := c.m[id]; ok {
		c.weight -= old.weight
	}
	c.tick++
	c.m[id] = &lruEntry[V]{stamp: stamp, v: v, weight: weight, used: c.tick}
	c.weight += weight
	for c.weight > c.max && len(c.m) > 1 {
		var oldest string
		for k, e := range c.m {
			if k != id && (oldest == "" || e.used < c.m[oldest].used) {
				oldest = k
			}
		}
		c.weight -= c.m[oldest].weight
		delete(c.m, oldest)
	}
}

// stamp is what changes when any of a conversation's files does, and how
// many bytes they hold.
func stamp(f *files) (string, int64) {
	var b strings.Builder
	var size int64
	for _, p := range []string{f.db, f.db + "-wal", f.pb, f.transcript, f.annotation} {
		if p == "" {
			continue
		}
		if st, err := os.Stat(p); err == nil {
			fmt.Fprintf(&b, "%s:%d:%d;", p, st.Size(), st.ModTime().UnixNano())
			size += st.Size()
		}
	}
	return b.String(), size
}

// summary is describe(read(id, f)), kept apart from the conversation.
func summary(id string, f *files) *machinev1.AntigravitySession {
	key, _ := stamp(f)
	if s, ok := summaries.get(id, key); ok {
		return proto.Clone(s).(*machinev1.AntigravitySession)
	}
	s := describe(read(id, f))
	summaries.put(id, key, proto.Clone(s).(*machinev1.AntigravitySession), 1)
	return s
}

// modified is when its files last changed.
func modified(f *files) time.Time {
	var t time.Time
	for _, p := range []string{f.db, f.db + "-wal", f.pb, f.transcript} {
		if p == "" {
			continue
		}
		if st, err := os.Stat(p); err == nil && st.ModTime().After(t) {
			t = st.ModTime()
		}
	}
	return t
}

func read(id string, f *files) *conv {
	key, size := stamp(f)
	if c, ok := convs.get(id, key); ok {
		return c
	}

	c := &conv{id: id, modified: modified(f)}
	var why []string

	var dbRes *dbParsed
	if f.db != "" {
		parsed, err := readDBFull(f.db)
		if err == nil && len(parsed.items) > 0 {
			dbRes = parsed
			c.dbData = parsed
			c.items = parsed.items
			c.cwd = parsed.cwd
			c.source = "db"
		} else {
			if err == nil {
				err = errors.New("no messages found in it")
			}
			why = append(why, "conversation database: "+err.Error())
			if parsed != nil && parsed.cwd != "" {
				c.cwd = parsed.cwd
			}
			if parsed != nil && (len(parsed.generations) > 0 || len(parsed.compactions) > 0) {
				c.dbData = parsed
			}
		}
	}

	if f.transcript != "" {
		var stepTimes map[int]dbStepTiming
		if c.dbData != nil {
			stepTimes = c.dbData.stepTimes
		}
		trRes, err := readTranscriptFull(f.transcript, stepTimes)
		if err == nil && len(trRes.items) > 0 {
			c.trData = trRes
			if c.cwd == "" && trRes.cwd != "" {
				c.cwd = trRes.cwd
			}
			if c.source == "db" && dbRes != nil {
				c.items = mergeDBAndTranscriptItems(dbRes.items, trRes.items)
			} else if c.source == "" {
				c.items = trRes.items
				c.source = "transcript"
			}
		} else if c.source == "" {
			if err == nil {
				err = errors.New("no messages found in it")
			}
			why = append(why, "transcript: "+err.Error())
		}
	}

	if c.source == "" && f.pb != "" && f.db == "" && f.transcript == "" {
		why = append(why, "an older version's encrypted conversation file")
	}
	if c.source == "" {
		if len(why) == 0 {
			why = append(why, "no conversation file")
		}
		c.err = strings.Join(why, "; ")
	}

	// Count turns (user + agent messages), userTurns, toolCalls, errorCount, and model.
	var turns, userTurns, toolCalls, errCount uint32
	for _, it := range c.items {
		switch it.kind {
		case "user":
			turns++
			userTurns++
		case "agent":
			turns++
		case "tool_call":
			toolCalls++
		case "error":
			errCount++
		}
	}
	hasTrErrors := c.trData != nil && c.trData.errCnt > 0
	if c.dbData != nil {
		for _, g := range c.dbData.generations {
			if g.modelName != "" {
				c.model = g.modelName
			}
			if g.errText != "" && !hasTrErrors {
				errCount++
			}
		}
	}
	if c.model == "" && c.trData != nil && c.trData.model != "" {
		c.model = c.trData.model
	}
	c.turns = turns
	c.userTurns = userTurns
	c.toolCalls = toolCalls
	c.errorCount = errCount

	if f.annotation != "" {
		c.title = annotationTitle(f.annotation)
	}
	if c.title == "" {
		for _, it := range c.items {
			if it.kind == "user" {
				c.title = firstLine(it.text)
				break
			}
		}
	}

	convs.put(id, key, c, size)
	return c
}

// mergeDBAndTranscriptItems preserves .db's authoritative user and assistant
// message texts/timestamps while interleaving tool_calls, GENERIC tool outputs,
// and ERROR_MESSAGE steps from transcript*.jsonl per turn.
func mergeDBAndTranscriptItems(dbItems, trItems []convItem) []convItem {
	hasExtra := false
	for _, it := range trItems {
		if it.kind == "tool_call" || it.kind == "tool_result" || it.kind == "error" {
			hasExtra = true
			break
		}
	}
	if !hasExtra {
		return dbItems
	}

	splitByUser := func(list []convItem) [][]convItem {
		var groups [][]convItem
		var cur []convItem
		for _, it := range list {
			if it.kind == "user" && len(cur) > 0 {
				groups = append(groups, cur)
				cur = nil
			}
			cur = append(cur, it)
		}
		if len(cur) > 0 {
			groups = append(groups, cur)
		}
		return groups
	}

	dbTurns := splitByUser(dbItems)
	trTurns := splitByUser(trItems)
	maxTurns := max(len(dbTurns), len(trTurns))

	var merged []convItem
	for t := 0; t < maxTurns; t++ {
		if t >= len(trTurns) {
			merged = append(merged, dbTurns[t]...)
			continue
		}
		if t >= len(dbTurns) {
			merged = append(merged, trTurns[t]...)
			continue
		}

		dbt := dbTurns[t]
		trt := trTurns[t]

		var dbUsers, dbAgents []convItem
		for _, it := range dbt {
			if it.kind == "user" {
				dbUsers = append(dbUsers, it)
			} else if it.kind == "agent" {
				dbAgents = append(dbAgents, it)
			}
		}

		dbUserIdx := 0
		dbAgentIdx := 0
		for _, it := range trt {
			switch it.kind {
			case "user":
				if dbUserIdx < len(dbUsers) {
					u := dbUsers[dbUserIdx]
					if u.at.IsZero() {
						u.at = it.at
					}
					merged = append(merged, u)
					dbUserIdx++
				} else {
					merged = append(merged, it)
				}
			case "agent":
				if dbAgentIdx < len(dbAgents) {
					a := dbAgents[dbAgentIdx]
					if a.at.IsZero() {
						a.at = it.at
					}
					merged = append(merged, a)
					dbAgentIdx++
				} else {
					merged = append(merged, it)
				}
			default:
				// tool_call, tool_result, error
				merged = append(merged, it)
			}
		}
		for ; dbUserIdx < len(dbUsers); dbUserIdx++ {
			merged = append(merged, dbUsers[dbUserIdx])
		}
		for ; dbAgentIdx < len(dbAgents); dbAgentIdx++ {
			merged = append(merged, dbAgents[dbAgentIdx])
		}
	}
	return merged
}

func sqliteFileURIPath(path string) string {
	p := filepath.ToSlash(path)
	p = strings.ReplaceAll(p, "%", "%25")
	p = strings.ReplaceAll(p, "?", "%3F")
	p = strings.ReplaceAll(p, "#", "%23")
	return p
}

// readDBFull reads a conversation database read-only: steps (including type 23
// checkpoints), gen_metadata ChatModelMetadata rows, and trajectory_metadata_blob.
func readDBFull(path string) (*dbParsed, error) {
	mode := "mode=ro"
	if _, err := os.Stat(path + "-wal"); errors.Is(err, os.ErrNotExist) {
		mode = "immutable=1"
	}
	db, err := sql.Open("sqlite", "file:"+sqliteFileURIPath(path)+"?"+mode+"&_pragma=query_only(1)&_pragma=busy_timeout(2000)")
	if err != nil {
		return nil, err
	}
	defer db.Close()
	db.SetMaxOpenConns(1)

	tables, err := tableNames(db)
	if err != nil {
		return nil, err
	}

	res := &dbParsed{
		stepTimes: map[int]dbStepTiming{},
	}

	if tables["trajectory_metadata_blob"] {
		var blob []byte
		if db.QueryRow(`SELECT data FROM trajectory_metadata_blob WHERE id='main'`).Scan(&blob) == nil {
			res.cwd = workspaceOf(blob)
		}
	}

	coveredSteps := map[int]bool{}
	coveredReqIDs := map[string]bool{}
	if tables["gen_metadata"] {
		genCols, _ := columns(db, "gen_metadata")
		if genCols["data"] {
			genOrder := "rowid"
			selIdx := "rowid"
			if genCols["idx"] {
				genOrder = `"idx"`
				selIdx = `"idx"`
			}
			gRows, gErr := db.Query(`SELECT ` + selIdx + `, data FROM "gen_metadata" ORDER BY ` + genOrder)
			if gErr == nil {
				for gRows.Next() {
					var idx sql.NullInt64
					var data []byte
					if gRows.Scan(&idx, &data) == nil && len(data) > 0 {
						if g, ok := decodeGenMetadata(int(idx.Int64), data); ok {
							res.generations = append(res.generations, g)
							for _, si := range g.stepIndices {
								coveredSteps[si] = true
							}
							if g.requestID != "" {
								coveredReqIDs[g.requestID] = true
							}
						}
					}
				}
				gRows.Close()
			}
		}
	}
	resolveGenRolesAndModels(res.generations)

	table, order := "", "rowid"
	var stepCols map[string]bool
	names := make([]string, 0, len(tables))
	for t := range tables {
		names = append(names, t)
	}
	slices.Sort(names)
	for _, t := range names {
		cols, err := columns(db, t)
		if err != nil {
			continue
		}
		if cols["step_type"] && cols["step_payload"] {
			table = t
			stepCols = cols
			if cols["idx"] {
				order = `"idx"`
			}
			break
		}
	}
	if table == "" {
		return res, errors.New("no table of steps (step_type, step_payload): this version's format can't be read yet")
	}

	idxExpr := "rowid"
	hasIdxCol := stepCols["idx"]
	if hasIdxCol {
		idxExpr = `"idx"`
	}
	statusExpr := "NULL"
	hasStatus := stepCols["status"]
	if hasStatus {
		statusExpr = `"status"`
	}
	metaExpr := "NULL"
	hasMetaCol := stepCols["metadata"]
	if hasMetaCol {
		metaExpr = `"metadata"`
	}

	q := fmt.Sprintf(`SELECT %s, step_type, %s, %s, step_payload FROM %s ORDER BY %s`,
		idxExpr, statusExpr, metaExpr, quote(table), order)
	rows, err := db.Query(q)
	if err != nil {
		return res, err
	}
	defer rows.Close()

	rowNum := 0
	for rows.Next() {
		var (
			rawIdx  sql.NullInt64
			kind    sql.NullInt64
			status  sql.NullInt64
			metaCol []byte
			payload []byte
		)
		if err := rows.Scan(&rawIdx, &kind, &status, &metaCol, &payload); err != nil {
			return res, err
		}
		stepIdx := rowNum
		if rawIdx.Valid {
			stepIdx = int(rawIdx.Int64)
		}
		rowNum++

		metaBytes := metaCol
		if len(metaBytes) == 0 {
			if m, ok := bytesField(payload, 5); ok {
				metaBytes = m
			}
		}
		timing := decodeStepTiming(metaBytes)
		if !timing.created.IsZero() || !timing.completed.IsZero() || !timing.finished.IsZero() {
			res.stepTimes[stepIdx] = timing
		}

		k := int(kind.Int64)
		switch k {
		case userInputStep, plannerResponseStep:
			if it, ok := stepItem(k, stepIdx, rawIdx.Valid, payload, timing); ok {
				res.items = append(res.items, it)
			}
		case checkpointStep:
			isComp, summaryTok := classifyCheckpointPayload(payload, status.Valid, int(status.Int64))
			cpAt := timing.created
			if cpAt.IsZero() {
				cpAt = timing.completed
			}
			if isComp {
				active := !status.Valid || status.Int64 == 3
				res.compactions = append(res.compactions, dbCompactionRecord{
					stepIdx:       stepIdx,
					active:        active,
					summaryTokens: summaryTok,
					at:            cpAt,
				})
			}
			if len(metaBytes) > 0 && !coveredSteps[stepIdx] {
				if cpu, ok := decodeCheckpointUsage(stepIdx, metaBytes, timing, isComp, res.generations, coveredReqIDs); ok {
					res.checkpointUsages = append(res.checkpointUsages, cpu)
				}
			}
		}
	}
	if err := rows.Err(); err != nil {
		return res, err
	}

	// Only the latest non-cleared compaction checkpoint remains active.
	lastActive := -1
	for i := range res.compactions {
		if res.compactions[i].active {
			lastActive = i
		}
		res.compactions[i].active = false
	}
	if lastActive >= 0 {
		res.compactions[lastActive].active = true
	}

	return res, nil
}

func tableNames(db *sql.DB) (map[string]bool, error) {
	rows, err := db.Query(`SELECT name FROM sqlite_master WHERE type='table'`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := map[string]bool{}
	for rows.Next() {
		var n string
		if err := rows.Scan(&n); err != nil {
			return nil, err
		}
		out[n] = true
	}
	return out, rows.Err()
}

func columns(db *sql.DB, table string) (map[string]bool, error) {
	rows, err := db.Query(`SELECT name FROM pragma_table_info(?)`, table)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := map[string]bool{}
	for rows.Next() {
		var n string
		if err := rows.Scan(&n); err != nil {
			return nil, err
		}
		out[n] = true
	}
	return out, rows.Err()
}

func quote(id string) string { return `"` + strings.ReplaceAll(id, `"`, `""`) + `"` }

func stepItem(kind, stepIdx int, hasStepIdx bool, payload []byte, timing dbStepTiming) (convItem, bool) {
	var nested protowire.Number
	var texts []protowire.Number
	switch kind {
	case userInputStep:
		nested, texts = 19, []protowire.Number{2, 1}
	case plannerResponseStep:
		nested, texts = 20, []protowire.Number{1, 8}
	default:
		return convItem{}, false
	}
	inner, ok := bytesField(payload, nested)
	if !ok {
		return convItem{}, false
	}
	text := ""
	for _, n := range texts {
		if b, ok := bytesField(inner, n); ok && utf8.Valid(b) {
			if text = strings.TrimSpace(string(b)); text != "" {
				break
			}
		}
	}
	if kind == userInputStep && text != "" {
		text = unwrapUserRequest(text)
	}
	if text == "" {
		return convItem{}, false
	}
	at := timing.created
	if at.IsZero() {
		if meta, ok := bytesField(payload, 5); ok {
			if ts, ok := bytesField(meta, 1); ok {
				at = timestampOf(ts)
			}
		}
	}
	itemKind := "agent"
	if kind == userInputStep {
		itemKind = "user"
	}
	return convItem{
		kind:       itemKind,
		text:       text,
		at:         at,
		stepIdx:    stepIdx,
		hasStepIdx: hasStepIdx,
	}, true
}

// --- Protobuf wire decoders for gen_metadata & step metadata ---

type wireFields struct {
	varints map[protowire.Number][]uint64
	bytes   map[protowire.Number][][]byte
}

func parseWireFields(b []byte) (wireFields, bool) {
	wf := wireFields{
		varints: map[protowire.Number][]uint64{},
		bytes:   map[protowire.Number][][]byte{},
	}
	for len(b) > 0 {
		num, typ, l := protowire.ConsumeTag(b)
		if l < 0 {
			return wf, false
		}
		b = b[l:]
		switch typ {
		case protowire.VarintType:
			v, l := protowire.ConsumeVarint(b)
			if l < 0 {
				return wf, false
			}
			wf.varints[num] = append(wf.varints[num], v)
			b = b[l:]
		case protowire.BytesType:
			v, l := protowire.ConsumeBytes(b)
			if l < 0 {
				return wf, false
			}
			wf.bytes[num] = append(wf.bytes[num], v)
			b = b[l:]
		default:
			l := protowire.ConsumeFieldValue(num, typ, b)
			if l < 0 {
				return wf, false
			}
			b = b[l:]
		}
	}
	return wf, true
}

func (w wireFields) firstVarint(n protowire.Number) (uint64, bool) {
	vs := w.varints[n]
	if len(vs) == 0 {
		return 0, false
	}
	return vs[0], true
}

func (w wireFields) firstBytes(n protowire.Number) ([]byte, bool) {
	bs := w.bytes[n]
	if len(bs) == 0 {
		return nil, false
	}
	return bs[0], true
}

func (w wireFields) firstString(n protowire.Number) string {
	b, ok := w.firstBytes(n)
	if !ok || !utf8.Valid(b) {
		return ""
	}
	return string(b)
}

func decodeGenMetadata(idx int, data []byte) (dbGenRecord, bool) {
	gen, ok := parseWireFields(data)
	if !ok {
		return dbGenRecord{}, false
	}
	var rec dbGenRecord
	rec.idx = idx
	rec.executionID = gen.firstString(4)
	rec.errText = strings.TrimSpace(gen.firstString(5))

	// step_indices in field 2: either unpacked varints or packed varint bytes.
	for _, v := range gen.varints[2] {
		rec.stepIndices = append(rec.stepIndices, int(v))
	}
	for _, packed := range gen.bytes[2] {
		for len(packed) > 0 {
			v, l := protowire.ConsumeVarint(packed)
			if l < 0 {
				break
			}
			rec.stepIndices = append(rec.stepIndices, int(v))
			packed = packed[l:]
		}
	}

	if plannerBytes, ok := gen.firstBytes(3); ok {
		if planner, ok := parseWireFields(plannerBytes); ok {
			if peBytes, ok := planner.firstBytes(60); ok {
				if pe, ok := parseWireFields(peBytes); ok {
					rec.executionModelEnum, _ = pe.firstVarint(1)
				}
			}
		}
	}

	if chatBytes, ok := gen.firstBytes(1); ok {
		if chat, ok := parseWireFields(chatBytes); ok {
			rec.modelEnum, _ = chat.firstVarint(3)
			rec.modelName = strings.TrimSpace(chat.firstString(21))
			if rec.modelName == "" {
				rec.modelName = strings.TrimSpace(chat.firstString(19))
			}
			if rec.modelName == "" && rec.modelEnum > 0 {
				rec.modelName = knownModelEnums[rec.modelEnum]
			}
			for _, kvBytes := range chat.bytes[20] {
				if kv, ok := parseWireFields(kvBytes); ok && kv.firstString(1) == "request_id" {
					rec.requestID = kv.firstString(2)
					break
				}
			}
			if usageBytes, ok := chat.firstBytes(4); ok {
				if usage, ok := parseWireFields(usageBytes); ok {
					rec.inputTokens, _ = usage.firstVarint(2)
					rec.outputTokens, _ = usage.firstVarint(3)
					rec.cacheReadTokens, _ = usage.firstVarint(5)
					rec.cacheWriteTokens, _ = usage.firstVarint(6)
					rec.thinkingTokens, _ = usage.firstVarint(9)
					rec.responseTokens, _ = usage.firstVarint(10)
				}
			}
			if ttftBytes, ok := chat.firstBytes(11); ok {
				if ms, ok := durationMillisOf(ttftBytes); ok {
					rec.ttftMs = ms
					rec.hasTtft = true
				}
			}
			if streamBytes, ok := chat.firstBytes(12); ok {
				if ms, ok := durationMillisOf(streamBytes); ok {
					rec.streamingMs = ms
					rec.hasStreaming = true
				}
			}
			if startBytes, ok := chat.firstBytes(9); ok {
				if start, ok := parseWireFields(startBytes); ok {
					if ctxBytes, ok := start.firstBytes(10); ok {
						if ctxW, ok := parseWireFields(ctxBytes); ok {
							maxTok, _ := ctxW.firstVarint(4)
							usedTok, _ := ctxW.firstVarint(1)
							if maxTok > 0 || usedTok > 0 {
								cm := &dbContextMeta{
									usedTokens: usedTok,
									maxTokens:  maxTok,
								}
								if bdBytes, ok := ctxW.firstBytes(3); ok {
									if bd, ok := parseWireFields(bdBytes); ok {
										for gi, gBytes := range bd.bytes[1] {
											g, ok := parseWireFields(gBytes)
											if !ok {
												continue
											}
											grp := rawCategoryGroup{
												key:   fmt.Sprintf("group-%d", gi),
												label: strings.TrimSpace(g.firstString(1)),
											}
											grp.tokens, _ = g.firstVarint(4)
											for _, cBytes := range g.bytes[5] {
												if ch, ok := parseWireFields(cBytes); ok {
													tok, _ := ch.firstVarint(3)
													grp.children = append(grp.children, rawCategoryChild{
														label:  strings.TrimSpace(ch.firstString(1)),
														tokens: tok,
													})
												}
											}
											cm.categories = append(cm.categories, grp)
										}
									}
								}
								rec.context = cm
							}
						}
					}
				}
			}
		}
	}
	return rec, true
}

func resolveGenRolesAndModels(gens []dbGenRecord) {
	for i := range gens {
		if gens[i].modelName == "" && gens[i].modelEnum > 0 {
			gens[i].modelName = knownModelEnums[gens[i].modelEnum]
		}
	}
}

func durationMillisOf(b []byte) (uint64, bool) {
	wf, ok := parseWireFields(b)
	if !ok {
		return 0, false
	}
	secs, hasS := wf.firstVarint(1)
	nanos, hasN := wf.firstVarint(2)
	if !hasS && !hasN {
		return 0, false
	}
	return secs*1000 + nanos/1e6, true
}

func decodeStepTiming(meta []byte) dbStepTiming {
	if len(meta) == 0 {
		return dbStepTiming{}
	}
	wf, ok := parseWireFields(meta)
	if !ok {
		return dbStepTiming{}
	}
	var out dbStepTiming
	if b, ok := wf.firstBytes(1); ok {
		out.created = timestampOf(b)
	}
	if b, ok := wf.firstBytes(6); ok {
		out.viewable = timestampOf(b)
	}
	if b, ok := wf.firstBytes(7); ok {
		out.finished = timestampOf(b)
	}
	if b, ok := wf.firstBytes(8); ok {
		out.completed = timestampOf(b)
	}
	if b, ok := wf.firstBytes(32); ok {
		out.started = timestampOf(b)
	}
	return out
}

func estimateTextTokens(text string) uint64 {
	if text == "" {
		return 0
	}
	cjk := 0
	total := 0
	for _, r := range text {
		total++
		if (r >= 0x4e00 && r <= 0x9fff) || (r >= 0x3400 && r <= 0x4dbf) || (r >= 0x3000 && r <= 0x303f) || (r >= 0xff00 && r <= 0xffef) {
			cjk++
		}
	}
	other := total - cjk
	est := math.Ceil(float64(cjk)*1.15 + float64(other)/3.8)
	if est <= 0 {
		return 0
	}
	return uint64(est)
}

func classifyCheckpointPayload(payload []byte, hasStatus bool, status int) (bool, uint64) {
	if len(payload) > 0 {
		if wf, ok := parseWireFields(payload); ok {
			if cpBytes, ok := wf.firstBytes(30); ok {
				if cp, ok := parseWireFields(cpBytes); ok {
					summary := cp.firstString(5)
					if summary != "" {
						toks := estimateTextTokens(summary)
						for _, reqBytes := range cp.bytes[30] {
							if reqW, ok := parseWireFields(reqBytes); ok {
								toks += estimateTextTokens(reqW.firstString(1))
							}
						}
						artCount := min(len(cp.bytes[14]), 200)
						toks += uint64(artCount * 35)
						if toks > 0 && toks < 500 {
							toks = 500
						}
						return true, toks
					}
					return false, 0
				}
			}
			if hasStatus && status == 5 {
				return true, 0
			}
			return false, 0
		}
	}
	if hasStatus && status == 5 {
		return true, 0
	}
	return false, 0
}

func decodeCheckpointUsage(
	stepIdx int,
	metaBytes []byte,
	timing dbStepTiming,
	isCompaction bool,
	gens []dbGenRecord,
	coveredReqIDs map[string]bool,
) (dbCheckpointUsage, bool) {
	wf, ok := parseWireFields(metaBytes)
	if !ok {
		return dbCheckpointUsage{}, false
	}
	var usage wireFields
	hasU := false
	if u9Bytes, ok := wf.firstBytes(9); ok {
		if u9, ok := parseWireFields(u9Bytes); ok {
			inT, _ := u9.firstVarint(2)
			outT, _ := u9.firstVarint(3)
			crT, _ := u9.firstVarint(5)
			if inT > 0 || outT > 0 || crT > 0 {
				usage = u9
				hasU = true
			}
		}
	}
	if !hasU {
		if f28Bytes, ok := wf.firstBytes(28); ok {
			if f28, ok := parseWireFields(f28Bytes); ok {
				if u2Bytes, ok := f28.firstBytes(2); ok {
					if u2, ok := parseWireFields(u2Bytes); ok {
						usage = u2
						hasU = true
					}
				}
			}
		}
	}
	if !hasU {
		return dbCheckpointUsage{}, false
	}
	modelEnum, _ := usage.firstVarint(1)
	inTok, _ := usage.firstVarint(2)
	outTok, _ := usage.firstVarint(3)
	cacheTok, _ := usage.firstVarint(5)
	thinkTok, _ := usage.firstVarint(9)
	reqID := usage.firstString(7)
	if reqID == "" {
		reqID = usage.firstString(11)
	}
	if reqID == "" {
		reqID = wf.firstString(35)
	}
	if (inTok+outTok+cacheTok == 0) || (reqID != "" && coveredReqIDs[reqID]) {
		return dbCheckpointUsage{}, false
	}
	if reqID != "" {
		coveredReqIDs[reqID] = true
	}

	modelName := knownModelEnums[modelEnum]
	if modelName == "" {
		for _, g := range gens {
			if g.modelName != "" {
				modelName = g.modelName
			}
		}
	}

	startAt := timing.created
	if startAt.IsZero() {
		startAt = timing.started
	}
	endAt := timing.completed
	if endAt.IsZero() {
		endAt = timing.finished
	}
	var durMs uint64
	var hasDur bool
	if !startAt.IsZero() && !endAt.IsZero() && !endAt.Before(startAt) {
		durMs = uint64(endAt.Sub(startAt).Milliseconds())
		hasDur = true
	}
	at := startAt
	if at.IsZero() {
		at = endAt
	}
	return dbCheckpointUsage{
		stepIdx:         stepIdx,
		modelEnum:       modelEnum,
		modelName:       modelName,
		requestID:       reqID,
		at:              at,
		durationMs:      durMs,
		hasDuration:     hasDur,
		inputTokens:     inTok,
		cacheReadTokens: cacheTok,
		outputTokens:    outTok,
		thinkingTokens:  thinkTok,
		isCompaction:    isCompaction,
	}, true
}

// bytesField is the first length-delimited field number n in a protobuf
// message; false when there is none, or the message can't be parsed.
func bytesField(b []byte, n protowire.Number) ([]byte, bool) {
	for len(b) > 0 {
		num, typ, l := protowire.ConsumeTag(b)
		if l < 0 {
			return nil, false
		}
		b = b[l:]
		if num == n && typ == protowire.BytesType {
			v, l := protowire.ConsumeBytes(b)
			if l < 0 {
				return nil, false
			}
			return v, true
		}
		l = protowire.ConsumeFieldValue(num, typ, b)
		if l < 0 {
			return nil, false
		}
		b = b[l:]
	}
	return nil, false
}

// timestampOf reads a google.protobuf.Timestamp's seconds (1) and nanos
// (2); zero when it has no seconds.
func timestampOf(b []byte) time.Time {
	var secs, nanos uint64
	for len(b) > 0 {
		num, typ, l := protowire.ConsumeTag(b)
		if l < 0 {
			break
		}
		b = b[l:]
		if typ == protowire.VarintType {
			v, l := protowire.ConsumeVarint(b)
			if l < 0 {
				break
			}
			switch num {
			case 1:
				secs = v
			case 2:
				nanos = v
			}
			b = b[l:]
			continue
		}
		l = protowire.ConsumeFieldValue(num, typ, b)
		if l < 0 {
			break
		}
		b = b[l:]
	}
	if secs == 0 || nanos >= 1e9 {
		return time.Time{}
	}
	return time.Unix(int64(secs), int64(nanos))
}

// workspaceOf is the folder a conversation works in, from its metadata:
// a file:// URI in field 7, or in any repeated field 1's field 1 or 2.
func workspaceOf(blob []byte) string {
	if b, ok := bytesField(blob, 7); ok {
		if p := filePath(string(b)); p != "" {
			return p
		}
	}
	wf, ok := parseWireFields(blob)
	if !ok {
		return ""
	}
	for _, inner := range wf.bytes[1] {
		for _, n := range []protowire.Number{1, 2} {
			if b, ok := bytesField(inner, n); ok {
				if p := filePath(string(b)); p != "" {
					return p
				}
			}
		}
	}
	return ""
}

// windowsDrive: a file URI's path on Windows ("/C:/…").
var windowsDrive = regexp.MustCompile(`^/[A-Za-z]:`)

// filePath is the local path a file:// URI names; "" for anything else.
func filePath(uri string) string {
	if !strings.HasPrefix(uri, "file://") {
		return ""
	}
	u, err := url.Parse(uri)
	if err != nil || u.Path == "" {
		return ""
	}
	p := u.Path
	if windowsDrive.MatchString(p) {
		return strings.ReplaceAll(p[1:], "/", `\`)
	}
	if u.Host != "" && u.Host != "localhost" { // a UNC path
		return `\\` + u.Host + strings.ReplaceAll(p, "/", `\`)
	}
	return p
}

// --- Transcript JSONL reader (#207) ---

type transcriptToolCall struct {
	ID     string          `json:"id"`
	CallID string          `json:"call_id"`
	Name   string          `json:"name"`
	Args   json.RawMessage `json:"args"`
}

type transcriptStep struct {
	Type             string               `json:"type"`
	Source           string               `json:"source"`
	StepIndex        *int                 `json:"step_index"`
	StepIndex2       *int                 `json:"stepIndex"`
	Model            string               `json:"model"`
	InputTokens      json.RawMessage      `json:"input_tokens"`
	CacheReadTokens  json.RawMessage      `json:"cache_read_tokens"`
	CacheWriteTokens json.RawMessage      `json:"cache_write_tokens"`
	OutputTokens     json.RawMessage      `json:"output_tokens"`
	ThinkingTokens   json.RawMessage      `json:"thinking_tokens"`
	ToolCalls        []transcriptToolCall `json:"tool_calls"`
	Content          json.RawMessage      `json:"content"`
	Response         json.RawMessage      `json:"response"`
	Error            json.RawMessage      `json:"error"`
	CreatedAt        json.RawMessage      `json:"created_at"`
	Created2         json.RawMessage      `json:"createdAt"`
}

var (
	userRequest      = regexp.MustCompile(`(?s)<USER_REQUEST>(.*?)</USER_REQUEST>`)
	modelSelectionRE = regexp.MustCompile("changed setting `Model Selection` from .*? to ([^\\r\\n]+?)\\.")
	genericHeaderRE  = regexp.MustCompile(`^(?:(?:Created At|Completed At):[^\r\n]*\r?\n)+`)
	createdAtLineRE  = regexp.MustCompile(`Created At:\s*([^\r\n]+)`)
	completedAtRE    = regexp.MustCompile(`Completed At:\s*([^\r\n]+)`)
	nonZeroExitRE    = regexp.MustCompile(`The command exited with code [1-9]\d*`)
)

func unwrapUserRequest(text string) string {
	if ms := userRequest.FindAllStringSubmatch(text, -1); len(ms) > 0 {
		var parts []string
		for _, m := range ms {
			if p := strings.TrimSpace(m[1]); p != "" {
				parts = append(parts, p)
			}
		}
		if len(parts) > 0 {
			return strings.Join(parts, "\n\n")
		}
	}
	return strings.TrimSpace(text)
}

func stripGenericHeaders(raw string) (cleaned string, createdAt, completedAt time.Time) {
	if m := createdAtLineRE.FindStringSubmatch(raw); m != nil {
		if t, err := time.Parse(time.RFC3339Nano, strings.TrimSpace(m[1])); err == nil {
			createdAt = t
		}
	}
	if m := completedAtRE.FindStringSubmatch(raw); m != nil {
		if t, err := time.Parse(time.RFC3339Nano, strings.TrimSpace(m[1])); err == nil {
			completedAt = t
		}
	}
	cleaned = strings.TrimSpace(genericHeaderRE.ReplaceAllString(raw, ""))
	return cleaned, createdAt, completedAt
}

func readTranscriptFull(path string, dbTimes map[int]dbStepTiming) (*trParsed, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()

	rd := bufio.NewReaderSize(f, 1<<20)
	var steps []transcriptStep
	res := &trParsed{}

	for n := 1; ; n++ {
		line, err := rd.ReadBytes('\n')
		if len(bytes.TrimSpace(line)) > 0 {
			var s transcriptStep
			if json.Unmarshal(line, &s) != nil {
				return nil, fmt.Errorf("line %d is not JSON: this version's format can't be read yet", n)
			}
			if res.cwd == "" && n <= 50 {
				var v any
				if json.Unmarshal(line, &v) == nil {
					res.cwd = filePath(uriIn(v))
				}
			}
			steps = append(steps, s)
		}
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, err
		}
	}

	consumedGeneric := map[int]bool{}
	var curTurn *trTurnRange
	selectedModel := ""

	stepIndexOf := func(s transcriptStep, fallback int) (int, bool) {
		if s.StepIndex != nil {
			return *s.StepIndex, true
		}
		if s.StepIndex2 != nil {
			return *s.StepIndex2, true
		}
		return fallback, false
	}
	stepTimeOf := func(s transcriptStep, stepIdx int, hasIdx bool) time.Time {
		if hasIdx && dbTimes != nil {
			if dt, ok := dbTimes[stepIdx]; ok && !dt.created.IsZero() {
				return dt.created
			}
		}
		at := jsonTime(s.CreatedAt)
		if at.IsZero() {
			at = jsonTime(s.Created2)
		}
		return at
	}

	for i, s := range steps {
		if consumedGeneric[i] {
			continue
		}
		stepIdx, hasIdx := stepIndexOf(s, i)
		at := stepTimeOf(s, stepIdx, hasIdx)

		content := s.Content
		if len(content) == 0 || string(content) == "null" {
			content = s.Response
		}
		rawText := jsonText(content)

		switch s.Type {
		case "USER_INPUT", "CORTEX_STEP_TYPE_USER_INPUT":
			if m := modelSelectionRE.FindStringSubmatch(rawText); m != nil {
				selectedModel = strings.TrimSpace(m[1])
				if res.model == "" {
					res.model = selectedModel
				}
			}
			// Preserve #184 behavior: skip explicit system-injected USER_INPUT lines.
			if s.Source != "" && s.Source != "USER_EXPLICIT" {
				continue
			}
			if strings.HasPrefix(strings.TrimSpace(rawText), "Error: The stream was interrupted") {
				continue
			}
			text := unwrapUserRequest(rawText)
			if text == "" {
				continue
			}
			res.items = append(res.items, convItem{
				kind:       "user",
				text:       text,
				at:         at,
				stepIdx:    stepIdx,
				hasStepIdx: hasIdx,
			})
			res.turns = append(res.turns, trTurnRange{
				turnNum:     len(res.turns) + 1,
				stepStart:   stepIdx,
				stepEnd:     stepIdx,
				startedAt:   at,
				selectedMdl: selectedModel,
			})
			curTurn = &res.turns[len(res.turns)-1]

		case "PLANNER_RESPONSE", "CORTEX_STEP_TYPE_PLANNER_RESPONSE":
			if curTurn != nil {
				curTurn.stepEnd = stepIdx
				if !at.IsZero() && at.After(curTurn.completedAt) {
					curTurn.completedAt = at
				}
			}
			mdl := strings.TrimSpace(s.Model)
			if mdl != "" {
				res.model = mdl
			}
			inTok := jsonUint64(s.InputTokens)
			crTok := jsonUint64(s.CacheReadTokens)
			cwTok := jsonUint64(s.CacheWriteTokens)
			outTok := jsonUint64(s.OutputTokens)
			thTok := jsonUint64(s.ThinkingTokens)
			if curTurn != nil && (inTok+crTok+cwTok+outTok+thTok > 0 || mdl != "") {
				curTurn.steps = append(curTurn.steps, trPlannerStep{
					stepIdx:          stepIdx,
					hasStepIdx:       hasIdx,
					at:               at,
					model:            mdl,
					inputTokens:      inTok,
					cacheReadTokens:  crTok,
					cacheWriteTokens: cwTok,
					outputTokens:     outTok,
					thinkingTokens:   thTok,
				})
			}

			if rawText != "" {
				res.items = append(res.items, convItem{
					kind:       "agent",
					text:       rawText,
					at:         at,
					stepIdx:    stepIdx,
					hasStepIdx: hasIdx,
				})
			}

			for c, tc := range s.ToolCalls {
				callID := strings.TrimSpace(tc.CallID)
				if callID == "" {
					callID = strings.TrimSpace(tc.ID)
				}
				if callID == "" {
					callID = fmt.Sprintf("step-%d-tool-%d", stepIdx, c)
				}
				tcProto := buildToolCallProto(callID, tc.Name, tc.Args)
				res.items = append(res.items, convItem{
					kind:       "tool_call",
					at:         at,
					stepIdx:    stepIdx,
					hasStepIdx: hasIdx,
					toolCall:   tcProto,
				})

				// Pair with following GENERIC step at i + 1 + c when available.
				genIdx := i + 1 + c
				if genIdx < len(steps) && (steps[genIdx].Type == "GENERIC" || steps[genIdx].Type == "CORTEX_STEP_TYPE_GENERIC") {
					consumedGeneric[genIdx] = true
					genStep := steps[genIdx]
					gStepIdx, gHasIdx := stepIndexOf(genStep, genIdx)
					rawGen := jsonText(genStep.Content)
					cleaned, _, completedAt := stripGenericHeaders(rawGen)
					resAt := stepTimeOf(genStep, gStepIdx, gHasIdx)
					if !completedAt.IsZero() {
						resAt = completedAt
					}
					if curTurn != nil {
						curTurn.stepEnd = gStepIdx
						if !resAt.IsZero() && resAt.After(curTurn.completedAt) {
							curTurn.completedAt = resAt
						}
					}
					isErr := strings.HasPrefix(cleaned, "Encountered error") ||
						strings.HasPrefix(cleaned, "Error:") ||
						nonZeroExitRE.MatchString(cleaned)
					const maxResultSummary = 16 << 10
					fullSize := uint64(len(cleaned))
					truncated := false
					summary := cleaned
					if len(summary) > maxResultSummary {
						summary = sliceUTF8Safe(summary, maxResultSummary)
						truncated = true
					}
					res.items = append(res.items, convItem{
						kind:       "tool_result",
						text:       cleaned,
						at:         resAt,
						stepIdx:    gStepIdx,
						hasStepIdx: gHasIdx,
						toolResult: &sessionv1.ToolResult{
							CallId:    callID,
							Summary:   summary,
							IsError:   isErr,
							Truncated: truncated,
							Size:      fullSize,
						},
					})
				}
			}

		case "ERROR_MESSAGE", "CORTEX_STEP_TYPE_ERROR_MESSAGE":
			errText := rawText
			if errText == "" {
				errText = jsonText(s.Error)
			}
			if errText == "" {
				errText = "Antigravity reported an error step"
			}
			res.errCnt++
			if curTurn != nil {
				curTurn.stepEnd = stepIdx
				if !at.IsZero() && at.After(curTurn.completedAt) {
					curTurn.completedAt = at
				}
			}
			res.items = append(res.items, convItem{
				kind:       "error",
				text:       errText,
				errMsg:     errText,
				at:         at,
				stepIdx:    stepIdx,
				hasStepIdx: hasIdx,
			})
		}
	}

	return res, nil
}

func buildToolCallProto(callID, rawName string, rawArgs json.RawMessage) *sessionv1.ToolCall {
	name := strings.TrimSpace(rawName)
	if name == "" {
		name = "tool"
	}
	var argsMap map[string]any
	if len(rawArgs) > 0 {
		_ = json.Unmarshal(rawArgs, &argsMap)
	}
	strArg := func(keys ...string) string {
		for _, k := range keys {
			v, ok := argsMap[k]
			if !ok || v == nil {
				continue
			}
			if s, ok := v.(string); ok {
				if strings.HasPrefix(s, `"`) {
					var unq string
					if json.Unmarshal([]byte(s), &unq) == nil {
						s = unq
					}
				}
				if strings.TrimSpace(s) != "" {
					return strings.TrimSpace(s)
				}
			}
		}
		return ""
	}

	lower := strings.ToLower(name)
	kind := "other"
	switch {
	case strings.Contains(lower, "run_command") || strings.Contains(lower, "command_status") || strings.Contains(lower, "manage_task") || strings.Contains(lower, "shell"):
		kind = "shell"
	case strings.Contains(lower, "view_file") || strings.Contains(lower, "read_file") || strings.Contains(lower, "list_dir") || strings.Contains(lower, "quick_outline"):
		kind = "read"
	case strings.Contains(lower, "write_to_file") || strings.Contains(lower, "write_file") || strings.Contains(lower, "replace_file") || strings.Contains(lower, "edit_file") || strings.Contains(lower, "apply_edits"):
		kind = "edit"
	case strings.Contains(lower, "search") || strings.Contains(lower, "find_by_name") || strings.Contains(lower, "grep"):
		kind = "search"
	case strings.Contains(lower, "browse") || strings.Contains(lower, "http") || strings.Contains(lower, "fetch"):
		kind = "network"
	case strings.Contains(lower, "mcp"):
		kind = "mcp"
	}

	pathVal := strArg("AbsolutePath", "TargetFile", "Path", "DirectoryPath", "path")
	cmdVal := strArg("CommandLine", "command")
	title := strArg("toolSummary", "toolAction", "Description")
	if title == "" {
		switch {
		case cmdVal != "":
			title = firstLine(cmdVal)
		case pathVal != "":
			norm := strings.ReplaceAll(pathVal, `\`, "/")
			if idx := strings.LastIndexByte(norm, '/'); idx >= 0 && idx+1 < len(norm) {
				title = norm[idx+1:]
			} else {
				title = norm
			}
		default:
			title = strArg("Query", "query", "Pattern", "pattern")
		}
	}

	summary := strings.TrimSpace(string(rawArgs))
	if summary == "" || summary == "null" || summary == "{}" {
		summary = title
	}
	if len(summary) > 4096 {
		summary = sliceUTF8Safe(summary, 4096)
	}

	return &sessionv1.ToolCall{
		CallId:  callID,
		Kind:    kind,
		Name:    name,
		Summary: summary,
		Title:   title,
	}
}

func sliceUTF8Safe(s string, maxBytes int) string {
	if len(s) <= maxBytes {
		return s
	}
	cut := maxBytes
	for cut > 0 && !utf8.RuneStart(s[cut]) {
		cut--
	}
	return s[:cut]
}

func jsonUint64(raw json.RawMessage) uint64 {
	if len(raw) == 0 || string(raw) == "null" {
		return 0
	}
	var u uint64
	if json.Unmarshal(raw, &u) == nil {
		return u
	}
	var f float64
	if json.Unmarshal(raw, &f) == nil && f > 0 {
		return uint64(f)
	}
	var s string
	if json.Unmarshal(raw, &s) == nil {
		var parsed uint64
		if _, err := fmt.Sscan(strings.TrimSpace(s), &parsed); err == nil {
			return parsed
		}
	}
	return 0
}

// jsonText is the text a log field holds: a string; an object's text,
// value, response, content, message or userResponse; a list's, a line each.
func jsonText(raw json.RawMessage) string {
	var v any
	if len(raw) == 0 || json.Unmarshal(raw, &v) != nil {
		return ""
	}
	return textOf(v)
}

func textOf(v any) string {
	switch v := v.(type) {
	case string:
		return strings.TrimSpace(v)
	case map[string]any:
		for _, k := range []string{"text", "value", "response", "content", "userResponse", "message"} {
			if x, ok := v[k]; ok {
				if t := textOf(x); t != "" {
					return t
				}
			}
		}
	case []any:
		var parts []string
		for _, x := range v {
			if t := textOf(x); t != "" {
				parts = append(parts, t)
			}
		}
		return strings.Join(parts, "\n")
	}
	return ""
}

// jsonTime reads a time as the log writes it: RFC 3339, {seconds, nanos},
// or seconds or milliseconds since 1970.
func jsonTime(raw json.RawMessage) time.Time {
	var v any
	if len(raw) == 0 || json.Unmarshal(raw, &v) != nil {
		return time.Time{}
	}
	num := func(f float64) time.Time {
		if f <= 0 {
			return time.Time{}
		}
		if f > 1e10 {
			return time.UnixMilli(int64(f))
		}
		return time.UnixMilli(int64(f * 1000))
	}
	switch v := v.(type) {
	case string:
		if t, err := time.Parse(time.RFC3339Nano, strings.TrimSpace(v)); err == nil {
			return t
		}
	case float64:
		return num(v)
	case map[string]any:
		secs, _ := v["seconds"].(float64)
		if s, ok := v["seconds"].(string); ok {
			fmt.Sscan(s, &secs)
		}
		nanos, _ := v["nanos"].(float64)
		if secs > 0 {
			return time.Unix(int64(secs), int64(nanos))
		}
	}
	return time.Time{}
}

// uriIn is the first file:// URI anywhere in a decoded JSON value.
func uriIn(v any) string {
	switch v := v.(type) {
	case string:
		if strings.HasPrefix(v, "file://") {
			return v
		}
	case map[string]any:
		keys := make([]string, 0, len(v))
		for k := range v {
			keys = append(keys, k)
		}
		slices.Sort(keys)
		for _, k := range keys {
			if u := uriIn(v[k]); u != "" {
				return u
			}
		}
	case []any:
		for _, x := range v {
			if u := uriIn(x); u != "" {
				return u
			}
		}
	}
	return ""
}

// annotationTitle is the title in an annotations file (protobuf text:
// title: "…").
var titleRE = regexp.MustCompile(`\btitle\s*:\s*"((?:\\.|[^"\\])*)"`)

func annotationTitle(path string) string {
	b, err := os.ReadFile(path)
	if err != nil || len(b) > 1<<20 {
		return ""
	}
	m := titleRE.FindSubmatch(b)
	if m == nil {
		return ""
	}
	return strings.TrimSpace(unescapeText(string(m[1])))
}

// unescapeText undoes protobuf text format's string escapes (\n, \", \\,
// octal and hex bytes), so a title in any script reads as written.
func unescapeText(s string) string {
	if !strings.Contains(s, `\`) {
		return s
	}
	var out []byte
	for i := 0; i < len(s); i++ {
		c := s[i]
		if c != '\\' || i+1 >= len(s) {
			out = append(out, c)
			continue
		}
		i++
		switch e := s[i]; e {
		case 'n':
			out = append(out, '\n')
		case 't':
			out = append(out, '\t')
		case 'r':
			out = append(out, '\r')
		case 'x':
			v, n := 0, 0
			for n < 2 && i+1 < len(s) && isHex(s[i+1]) {
				i++
				v = v*16 + hexVal(s[i])
				n++
			}
			out = append(out, byte(v))
		case '0', '1', '2', '3', '4', '5', '6', '7':
			v := int(e - '0')
			for n := 1; n < 3 && i+1 < len(s) && s[i+1] >= '0' && s[i+1] <= '7'; n++ {
				i++
				v = v*8 + int(s[i]-'0')
			}
			out = append(out, byte(v))
		default:
			out = append(out, e)
		}
	}
	if !utf8.Valid(out) {
		return s
	}
	return string(out)
}

func isHex(c byte) bool {
	return c >= '0' && c <= '9' || c >= 'a' && c <= 'f' || c >= 'A' && c <= 'F'
}

func hexVal(c byte) int {
	switch {
	case c >= 'a':
		return int(c-'a') + 10
	case c >= 'A':
		return int(c-'A') + 10
	}
	return int(c - '0')
}

// firstLine is a text's first line that isn't blank, at most 120
// characters.
func firstLine(s string) string {
	for _, l := range strings.Split(s, "\n") {
		if l = strings.TrimSpace(l); l != "" {
			if r := []rune(l); len(r) > 120 {
				return string(r[:120])
			}
			return l
		}
	}
	return ""
}
