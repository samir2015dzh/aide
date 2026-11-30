package agyapp

import (
	"database/sql"
	"math"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
	"unicode/utf16"

	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

const (
	idMerge = "4f3c2a1e-6b7d-4c8e-9a10-555555555555"
	idSplit = "5f3c2a1e-6b7d-4c8e-9a10-666666666666"
	idCode  = "6f3c2a1e-6b7d-4c8e-9a10-777777777777"
)

func pbVarint(b []byte, num protowire.Number, v uint64) []byte {
	b = protowire.AppendTag(b, num, protowire.VarintType)
	return protowire.AppendVarint(b, v)
}

func pbBytes(b []byte, num protowire.Number, v []byte) []byte {
	b = protowire.AppendTag(b, num, protowire.BytesType)
	return protowire.AppendBytes(b, v)
}

func pbString(b []byte, num protowire.Number, s string) []byte {
	return pbBytes(b, num, []byte(s))
}

func pbTimestamp(t time.Time) []byte {
	var b []byte
	b = pbVarint(b, 1, uint64(t.Unix()))
	if ns := t.Nanosecond(); ns > 0 {
		b = pbVarint(b, 2, uint64(ns))
	}
	return b
}

func pbDurationMs(ms uint64) []byte {
	var b []byte
	if ms >= 1000 {
		b = pbVarint(b, 1, ms/1000)
	}
	remNs := (ms % 1000) * 1_000_000
	if remNs > 0 || ms == 0 {
		b = pbVarint(b, 2, remNs)
	}
	return b
}

func pbStepMeta(created, completed time.Time) []byte {
	var b []byte
	if !created.IsZero() {
		b = pbBytes(b, 1, pbTimestamp(created))
	}
	if !completed.IsZero() {
		b = pbBytes(b, 7, pbTimestamp(completed))
		b = pbBytes(b, 8, pbTimestamp(completed))
	}
	return b
}

type genFixture struct {
	stepIndices []int
	modelEnum   uint64
	modelName   string
	inTok       uint64
	cacheRead   uint64
	cacheWrite  uint64
	outTok      uint64
	thinkTok    uint64
	ttftMs      uint64
	streamMs    uint64
	maxTok      uint64
	usedTok     uint64
	categories  []rawCategoryGroup
	errText     string
}

func encodeGenMetadataBlob(g genFixture) []byte {
	var usage []byte
	if g.inTok > 0 {
		usage = pbVarint(usage, 2, g.inTok)
	}
	if g.outTok > 0 {
		usage = pbVarint(usage, 3, g.outTok)
	}
	if g.cacheRead > 0 {
		usage = pbVarint(usage, 5, g.cacheRead)
	}
	if g.cacheWrite > 0 {
		usage = pbVarint(usage, 6, g.cacheWrite)
	}
	if g.thinkTok > 0 {
		usage = pbVarint(usage, 9, g.thinkTok)
	}

	var chat []byte
	if g.modelEnum > 0 {
		chat = pbVarint(chat, 3, g.modelEnum)
	}
	if g.modelName != "" {
		chat = pbString(chat, 21, g.modelName)
	}
	if len(usage) > 0 {
		chat = pbBytes(chat, 4, usage)
	}
	if g.ttftMs > 0 {
		chat = pbBytes(chat, 11, pbDurationMs(g.ttftMs))
	}
	if g.streamMs > 0 {
		chat = pbBytes(chat, 12, pbDurationMs(g.streamMs))
	}
	if g.maxTok > 0 || g.usedTok > 0 || len(g.categories) > 0 {
		var bd []byte
		for _, cat := range g.categories {
			var grp []byte
			grp = pbString(grp, 1, cat.label)
			grp = pbVarint(grp, 4, cat.tokens)
			for _, ch := range cat.children {
				var cb []byte
				cb = pbString(cb, 1, ch.label)
				cb = pbVarint(cb, 3, ch.tokens)
				grp = pbBytes(grp, 5, cb)
			}
			bd = pbBytes(bd, 1, grp)
		}
		var ctxW []byte
		if g.usedTok > 0 {
			ctxW = pbVarint(ctxW, 1, g.usedTok)
		}
		if len(bd) > 0 {
			ctxW = pbBytes(ctxW, 3, bd)
		}
		if g.maxTok > 0 {
			ctxW = pbVarint(ctxW, 4, g.maxTok)
		}
		var startInfo []byte
		startInfo = pbBytes(startInfo, 10, ctxW)
		chat = pbBytes(chat, 9, startInfo)
	}

	var root []byte
	if len(chat) > 0 {
		root = pbBytes(root, 1, chat)
	}
	for _, si := range g.stepIndices {
		root = pbVarint(root, 2, uint64(si))
	}
	if g.errText != "" {
		root = pbString(root, 5, g.errText)
	}
	return root
}

func encodeCheckpointPayload(summary string, artifactCount int) []byte {
	var cp []byte
	if summary != "" {
		cp = pbString(cp, 5, summary)
	}
	for i := 0; i < artifactCount; i++ {
		cp = pbBytes(cp, 14, pbString(nil, 1, "artifact.md"))
	}
	return pbBytes(nil, 30, cp)
}

func TestFoldersForAndMultiFolderMerge(t *testing.T) {
	gemHome := t.TempDir()
	primary := filepath.Join(gemHome, "antigravity")
	if err := os.MkdirAll(primary, 0o755); err != nil {
		t.Fatal(err)
	}

	env := []string{"GEMINI_HOME=" + gemHome}
	got := FoldersFor(env)
	if len(got) != 1 || got[0] != primary {
		t.Fatalf("FoldersFor without cli dir = %v, want [%s]", got, primary)
	}

	cliDir := filepath.Join(gemHome, "antigravity-cli")
	if err := os.MkdirAll(cliDir, 0o755); err != nil {
		t.Fatal(err)
	}
	got = FoldersFor(env)
	if len(got) != 2 || got[0] != primary || got[1] != cliDir {
		t.Fatalf("FoldersFor with cli dir = %v, want [%s %s]", got, primary, cliDir)
	}

	// Put .db in primary and transcript_full.jsonl in cliDir for the same session ID.
	t0 := time.Date(2026, 11, 30, 10, 0, 0, 0, time.UTC)
	makeDB(t, filepath.Join(primary, "conversations", idSplit+".db"), "file:///workspace/split-proj", [][2]any{
		{14, step(19, 2, "<USER_REQUEST>inspect split folders</USER_REQUEST>", t0)},
		{15, step(20, 1, "Split archive answer", t0.Add(10*time.Second))},
	})
	write(t, filepath.Join(cliDir, "brain", idSplit, ".system_generated", "logs", "transcript_full.jsonl"),
		`{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<USER_REQUEST>inspect split folders</USER_REQUEST>","created_at":"2026-11-30T10:00:00Z"}`+"\n"+
			`{"type":"PLANNER_RESPONSE","step_index":1,"model":"gemini-4-neon","input_tokens":5000,"cache_read_tokens":4000,"output_tokens":200,"response":"Split archive answer","tool_calls":[{"call_id":"call-1","name":"view_file","args":{"AbsolutePath":"/workspace/split-proj/app.go"}}],"created_at":"2026-11-30T10:00:05Z"}`+"\n"+
			`{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T10:00:05Z\nCompleted At: 2026-11-30T10:00:06Z\npackage main\n"}`+"\n")

	listed := ListFolders(got)
	if len(listed) != 1 {
		t.Fatalf("ListFolders len = %d, want 1", len(listed))
	}
	if listed[0].SessionId != idSplit || listed[0].ToolCalls != 1 || listed[0].Model != "gemini-4-neon" || listed[0].UserTurns != 1 || listed[0].Turns != 2 {
		t.Fatalf("ListFolders[0] = %+v", listed[0])
	}

	sess, evs, stats, err := ReadFolders(got, idSplit, t0.Add(30*time.Second))
	if err != nil {
		t.Fatalf("ReadFolders error: %v", err)
	}
	if sess.Cwd != "/workspace/split-proj" || len(evs) != 4 {
		t.Fatalf("ReadFolders session=%+v events=%d (want 4)", sess, len(evs))
	}
	if stats.CacheReadTokens != 4000 || stats.UncachedInputTokens != 5000 || stats.CacheStatus.GetWarmth() != "hot" {
		t.Fatalf("ReadFolders stats = %+v", stats)
	}
}

func TestReadBrainArtifacts(t *testing.T) {
	dir := Folder(t.TempDir())
	base := filepath.Join(dir, "brain", idMerge)
	write(t, filepath.Join(base, "task.md"), "  # Tasks\n- [x] Ship #207\n")
	write(t, filepath.Join(base, "implementation_plan.md"), "# Plan\nDetails")
	write(t, filepath.Join(base, "walkthrough.md"), "# Walkthrough\nPassed")

	taskMd, planMd, walkMd := ReadBrainArtifacts(dir, idMerge)
	if taskMd != "# Tasks\n- [x] Ship #207" || planMd != "# Plan\nDetails" || walkMd != "# Walkthrough\nPassed" {
		t.Fatalf("ReadBrainArtifacts got (%q, %q, %q)", taskMd, planMd, walkMd)
	}

	// Reject path traversal / non-UUID IDs and symlinks.
	if a, b, c := ReadBrainArtifacts(dir, "../"+idMerge); a != "" || b != "" || c != "" {
		t.Fatalf("expected empty artifacts on traversal ID, got (%q, %q, %q)", a, b, c)
	}
	secret := filepath.Join(t.TempDir(), "secret.md")
	write(t, secret, "do not read")
	_ = os.Remove(filepath.Join(base, "walkthrough.md"))
	if err := os.Symlink(secret, filepath.Join(base, "walkthrough.md")); err == nil {
		_, _, symWalk := ReadBrainArtifacts(dir, idMerge)
		if symWalk != "" {
			t.Fatalf("expected symlinked artifact to be ignored, got %q", symWalk)
		}
	}
}

func TestDBAndTranscriptMergeAndDetailedStats(t *testing.T) {
	dir := Folder(t.TempDir())
	dbPath := filepath.Join(dir, "conversations", idMerge+".db")
	if err := os.MkdirAll(filepath.Dir(dbPath), 0o755); err != nil {
		t.Fatal(err)
	}
	db, err := sql.Open("sqlite", "file:"+dbPath)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()

	_, err = db.Exec(`
		CREATE TABLE trajectory_metadata_blob (id TEXT PRIMARY KEY, data BLOB);
		CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB, step_payload BLOB);
		CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
	`)
	if err != nil {
		t.Fatal(err)
	}

	wsBlob := pbString(nil, 7, "file:///workspace/merge-app")
	if _, err := db.Exec(`INSERT INTO trajectory_metadata_blob VALUES ('main', ?)`, wsBlob); err != nil {
		t.Fatal(err)
	}

	t0 := time.Date(2026, 11, 30, 11, 0, 0, 0, time.UTC)
	t1 := t0.Add(15 * time.Second)
	tComp := t0.Add(40 * time.Second)
	t2 := t0.Add(60 * time.Second)
	t3 := t0.Add(90 * time.Second)

	stepsRows := []struct {
		idx     int
		sType   int
		status  int
		meta    []byte
		payload []byte
	}{
		{0, 14, 3, pbStepMeta(t0, t0), step(19, 2, "<ctx>meta</ctx><USER_REQUEST>run unit tests</USER_REQUEST>", t0)},
		{1, 15, 3, pbStepMeta(t1, t1.Add(4*time.Second)), step(20, 1, "Running tests and checking results.", t1)},
		// Historical cleared checkpoint (status=4) followed by active compaction checkpoint (status=3).
		{4, 23, 4, pbStepMeta(tComp.Add(-5*time.Second), tComp.Add(-4*time.Second)), encodeCheckpointPayload("Older summary text for earlier turn.", 1)},
		{5, 23, 3, pbStepMeta(tComp, tComp.Add(time.Second)), encodeCheckpointPayload(strings.Repeat("Compacted conversation summary ", 80), 2)},
		{6, 14, 3, pbStepMeta(t2, t2), step(19, 2, "<USER_REQUEST>fix failing check</USER_REQUEST>", t2)},
		{7, 15, 3, pbStepMeta(t3, t3.Add(5*time.Second)), step(20, 1, "Fixed the failing check cleanly.", t3)},
	}
	for _, sr := range stepsRows {
		if _, err := db.Exec(`INSERT INTO steps (idx, step_type, status, metadata, step_payload) VALUES (?, ?, ?, ?, ?)`,
			sr.idx, sr.sType, sr.status, sr.meta, sr.payload); err != nil {
			t.Fatal(err)
		}
	}

	// Turn 1: strong cache read (80% hit: 20k uncached + 80k cacheRead = 100k).
	gen1 := encodeGenMetadataBlob(genFixture{
		stepIndices: []int{1},
		modelEnum:   1427, // Gemini 4 Carbon (High)
		inTok:       20_000,
		cacheRead:   80_000,
		outTok:      400,
		thinkTok:    150,
		ttftMs:      600,
		streamMs:    2_000, // 400 tok / 2s = 200 tok/s
		maxTok:      1_000_000,
		usedTok:     100_000,
	})
	// Turn 2 (within 75s <= 180s gap, similar context size 105k, but cacheRead dropped to 0 -> "cleared" anomaly!).
	// Categories intentionally have unaligned raw proportions (333, 333, 333) so Hamilton apportionment
	// must distribute remainders to sum to exact 105,000, and split "Skills" out of "System Prompt".
	gen2 := encodeGenMetadataBlob(genFixture{
		stepIndices: []int{7},
		modelEnum:   1427,
		inTok:       105_000,
		cacheRead:   0,
		cacheWrite:  0,
		outTok:      600,
		thinkTok:    250,
		ttftMs:      1_000,
		streamMs:    3_000, // 600 tok / 3s = 200 tok/s
		maxTok:      1_000_000,
		usedTok:     105_000,
		categories: []rawCategoryGroup{
			{
				label:  "System Prompt",
				tokens: 333,
				children: []rawCategoryChild{
					{label: "Core", tokens: 222},
					{label: "Skills", tokens: 111},
				},
			},
			{label: "Tools", tokens: 333},
			{label: "Chat Messages", tokens: 333},
		},
	})
	if _, err := db.Exec(`INSERT INTO gen_metadata (idx, data) VALUES (0, ?), (1, ?)`, gen1, gen2); err != nil {
		t.Fatal(err)
	}

	// Write transcript_full.jsonl with tool_calls + GENERIC outputs (with Created At / Completed At headers) + ERROR_MESSAGE.
	trLines := []string{
		`{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<ctx>meta</ctx><USER_REQUEST>run unit tests</USER_REQUEST>","created_at":"2026-11-30T11:00:00Z"}`,
		`{"type":"PLANNER_RESPONSE","step_index":1,"response":"Running tests and checking results.","tool_calls":[{"id":"tc-shell-1","name":"run_command","args":{"CommandLine":"go test ./...","toolSummary":"Run unit tests"}}],"created_at":"2026-11-30T11:00:15Z"}`,
		`{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T11:00:16Z\nCompleted At: 2026-11-30T11:00:18Z\nThe command exited with code 1\nFAIL\texample/pkg\t0.12s"}`,
		`{"type":"ERROR_MESSAGE","step_index":3,"error":{"message":"Transient upstream stream glitch"},"created_at":"2026-11-30T11:00:25Z"}`,
		`{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":6,"content":"<USER_REQUEST>fix failing check</USER_REQUEST>","created_at":"2026-11-30T11:01:00Z"}`,
		`{"type":"PLANNER_RESPONSE","step_index":7,"response":"Fixed the failing check cleanly.","tool_calls":[{"call_id":"tc-edit-2","name":"apply_edits","args":{"TargetFile":"/workspace/merge-app/check.go"}}],"created_at":"2026-11-30T11:01:30Z"}`,
		`{"type":"GENERIC","step_index":8,"content":"Created At: 2026-11-30T11:01:31Z\nCompleted At: 2026-11-30T11:01:32Z\nApplied 1 hunk to check.go"}`,
	}
	write(t, filepath.Join(dir, "brain", idMerge, ".system_generated", "logs", "transcript_full.jsonl"),
		strings.Join(trLines, "\n")+"\n")

	sess, evs, stats, err := ReadDetailed(dir, idMerge, t3.Add(120*time.Second))
	if err != nil {
		t.Fatalf("ReadDetailed error: %v", err)
	}

	if sess.Source != "db" || sess.Cwd != "/workspace/merge-app" {
		t.Fatalf("unexpected session metadata: %+v", sess)
	}
	if sess.Model != "Gemini 4 Carbon (High)" {
		t.Fatalf("Model = %q, want Gemini 4 Carbon (High)", sess.Model)
	}
	// Preserve #184: Turns counts user+agent messages (4), UserTurns counts user messages (2).
	if sess.Turns != 4 || sess.UserTurns != 2 || sess.ToolCalls != 2 || sess.ErrorCount != 1 {
		t.Fatalf("counts mismatch: Turns=%d UserTurns=%d ToolCalls=%d ErrorCount=%d",
			sess.Turns, sess.UserTurns, sess.ToolCalls, sess.ErrorCount)
	}

	// Verify merged event stream has UserMessage, AgentMessage, ToolCall, ToolResult (stripped headers!), ErrorEvent.
	if len(evs) != 9 {
		t.Fatalf("len(evs) = %d, want 9", len(evs))
	}
	for i, ev := range evs {
		if ev.Seq != uint64(i+1) {
			t.Fatalf("ev[%d].Seq = %d, want %d", i, ev.Seq, i+1)
		}
	}
	tc1 := evs[2].GetToolCall()
	tr1 := evs[3].GetToolResult()
	if tc1 == nil || tc1.CallId != "tc-shell-1" || tc1.Kind != "shell" || tc1.Title != "Run unit tests" {
		t.Fatalf("unexpected first ToolCall: %+v", tc1)
	}
	if tr1 == nil || tr1.CallId != "tc-shell-1" || !tr1.IsError || strings.Contains(tr1.Summary, "Created At:") || !strings.Contains(tr1.Summary, "FAIL\texample/pkg") {
		t.Fatalf("unexpected first ToolResult: %+v", tr1)
	}
	if evs[4].GetError().GetMessage() != "Transient upstream stream glitch" {
		t.Fatalf("unexpected ErrorEvent: %+v", evs[4].GetError())
	}

	// Verify stats: Hamilton apportionment sum == ContextUsedTokens (105,000), Skills separated, no "free".
	if stats.Source != "archive_db" || stats.ContextUsedTokens != 105_000 || stats.ContextMaxTokens != 1_000_000 {
		t.Fatalf("context stats mismatch: %+v", stats)
	}
	if len(stats.ContextCategories) != 4 {
		t.Fatalf("ContextCategories len = %d, want 4 (System Prompt, Skills, Tools, Chat Messages): %+v",
			len(stats.ContextCategories), stats.ContextCategories)
	}
	var catSum uint64
	hasSkills := false
	for _, cat := range stats.ContextCategories {
		if cat.Key == "free" {
			t.Fatalf("ContextCategories must not include free capacity pill: %+v", cat)
		}
		if cat.Key == "skills" && cat.Label == "Skills" {
			hasSkills = true
		}
		catSum += cat.Tokens
	}
	if !hasSkills || catSum != stats.ContextUsedTokens {
		t.Fatalf("Hamilton sum=%d (want %d), hasSkills=%v", catSum, stats.ContextUsedTokens, hasSkills)
	}

	// Verify compactions: 2 checkpoints, only the second is active.
	if len(stats.Compactions) != 2 || stats.Compactions[0].Active || !stats.Compactions[1].Active || stats.Compactions[1].SummaryTokensEst < 500 {
		t.Fatalf("Compactions mismatch: %+v", stats.Compactions)
	}
	if stats.CompactionCount != 2 {
		t.Fatalf("CompactionCount = %d, want 2", stats.CompactionCount)
	}

	// Verify token totals, TTFT, tok/s, reference cost, and short-interval cache "cleared" anomaly.
	if stats.UncachedInputTokens != 125_000 || stats.CacheReadTokens != 80_000 || stats.OutputTokens != 1_000 || stats.ThinkingTokens != 400 {
		t.Fatalf("token totals mismatch: %+v", stats)
	}
	if stats.AvgTtftMs != 800 || stats.TokensPerSecond != 200.0 || stats.PeakTokensPerSecond != 200.0 {
		t.Fatalf("speed stats mismatch: avgTtft=%d tps=%v peak=%v",
			stats.AvgTtftMs, stats.TokensPerSecond, stats.PeakTokensPerSecond)
	}
	// Expected cost for gemini-4-carbon (in=$4/M, cacheRead=$0.2/M, out=$20/M):
	// (125000*4 + 80000*0.2 + 1000*20) / 1e6 = (500000 + 16000 + 20000) / 1e6 = 0.536 USD.
	if math.Abs(stats.ReferenceCostUsd-0.536) > 1e-6 {
		t.Fatalf("ReferenceCostUsd = %v, want 0.536", stats.ReferenceCostUsd)
	}
	if stats.CacheAnomalyCount != 1 || stats.Turns[1].CacheAnomaly != "cleared" {
		t.Fatalf("expected 1 'cleared' cache anomaly on turn 2: count=%d turns=%+v", stats.CacheAnomalyCount, stats.Turns)
	}
	if stats.CacheStatus.GetWarmth() != "warm" || stats.CacheStatus.GetLastDropCause() != "cleared" || stats.CacheStatus.GetLastDropWastedTokens() != 80_000 {
		t.Fatalf("CacheStatus (at +120s) mismatch: %+v", stats.CacheStatus)
	}

	// Check "cold" after 300s TTL.
	coldStats, err := ReadStats(dir, idMerge, t3.Add(305*time.Second))
	if err != nil || coldStats.CacheStatus.GetWarmth() != "cold" {
		t.Fatalf("CacheStatus (at +305s) = %+v, err=%v", coldStats.GetCacheStatus(), err)
	}
}

func TestModelContextWindowAndPricing(t *testing.T) {
	windowCases := []struct {
		model string
		want  uint64
	}{
		{"gemini-4-carbon", 1_000_000},
		{"Gemini 3.8 Flash (Medium)", 1_000_000},
		{"provider::gpt-6-preview", 1_000_000},
		{"openai/gpt-5.4-turbo", 1_000_000},
		{"gpt-4.1-mini", 1_000_000},
		{"gpt-5-high", 400_000},
		{"Claude Opus 5.5 (High)", 200_000},
		{"o3-mini", 200_000},
		{"o4-mini", 200_000},
		{"Orchestrator (Claude Sonnet 4.6)", 200_000},
		{"Orchestrator (Argon)", 1_000_000},
		{"deepseek-chat", 128_000},
		{"gpt-4o-2026", 128_000},
		{"custom-unknown-llm", 200_000},
	}
	for _, tc := range windowCases {
		if got := EstimateModelContextWindow(tc.model); got != tc.want {
			t.Errorf("EstimateModelContextWindow(%q) = %d, want %d", tc.model, got, tc.want)
		}
	}

	costCases := []struct {
		model                              string
		uncached, cacheRead, cacheWrite, o uint64
		wantUSD                            float64
		wantOK                             bool
	}{
		{"Gemini 4 Carbon (High)", 1_000_000, 1_000_000, 1_000_000, 1_000_000, 4.0 + 0.2 + 4.0 + 20.0, true},
		{"gemini-4-argon", 500_000, 2_000_000, 0, 100_000, 2.0 + 0.4 + 2.0, true},
		{"Gemini 4 Neon (Medium)", 1_000_000, 1_000_000, 1_000_000, 1_000_000, 3.0 + 0.15 + 3.0 + 15.0, true},
		{"gemini-4-hydrogen-xhigh", 1_000_000, 1_000_000, 1_000_000, 1_000_000, 1.5 + 0.075 + 1.5 + 7.5, true},
		{"Claude Opus 5.5 (High)", 1_000_000, 1_000_000, 1_000_000, 1_000_000, 4.0 + 0.2 + 5.0 + 20.0, true},
		{"claude-sonnet-5.5", 1_000_000, 1_000_000, 1_000_000, 1_000_000, 2.0 + 0.1 + 2.5 + 10.0, true},
		{"unknown-local-model", 100_000, 50_000, 0, 10_000, 0, false},
	}
	for _, tc := range costCases {
		got, ok := EstimateReferenceCost(tc.model, tc.uncached, tc.cacheRead, tc.cacheWrite, tc.o)
		if ok != tc.wantOK || math.Abs(got-tc.wantUSD) > 1e-6 {
			t.Errorf("EstimateReferenceCost(%q) = (%v, %v), want (%v, %v)", tc.model, got, ok, tc.wantUSD, tc.wantOK)
		}
	}
}

func TestSpeedGuardsTukeyIQRAndCacheAnomalies(t *testing.T) {
	// 1. Buffered tail flush guard: 800 tokens flushed in 200ms after a 10,000ms wait (2% stream ratio).
	sp := computeSpeedSample(800, 9800, 200, 10_000, true, true)
	if sp.isStreamed {
		t.Fatalf("expected buffered tail flush to reject streamingMs denominator: %+v", sp)
	}
	if sp.tps != 80.0 {
		t.Fatalf("buffered tail flush tps = %v, want 80.0 (using whole duration 10s)", sp.tps)
	}

	// 2. Tukey IQR outlier rejection on >= 5 sustained samples.
	samples := []speedSample{
		computeSpeedSample(300, 500, 4000, 4500, true, true),     // 75.0 tok/s
		computeSpeedSample(320, 500, 4000, 4500, true, true),     // 80.0 tok/s
		computeSpeedSample(340, 500, 4000, 4500, true, true),     // 85.0 tok/s
		computeSpeedSample(360, 500, 4000, 4500, true, true),     // 90.0 tok/s
		computeSpeedSample(380, 500, 4000, 4500, true, true),     // 95.0 tok/s
		computeSpeedSample(3000, 25000, 3000, 28000, true, true), // 1000.0 tok/s spike (wholeTps = 107.1 < 500)
	}
	peak := robustPeakTps(samples)
	if peak != 95.0 {
		t.Fatalf("robustPeakTps = %v, want 95.0 (1000 tok/s outlier rejected)", peak)
	}

	// 3. Short-interval cache anomalies ("dropped", "missed") AND compaction reset (>28% & >30k drop).
	base := time.Date(2026, 11, 30, 12, 0, 0, 0, time.UTC)
	turns := []*sessionv1.AntigravityTurnStat{
		{
			Turn: 1, StepIndex: 1, Model: "gemini-4-carbon",
			UncachedInputTokens: 10_000, CacheReadTokens: 90_000, ContextTokens: 100_000,
			CacheHitPercent: 90.0, Timestamp: timestamppb.New(base),
		},
		{
			// 60s later: cache hit drops from 90% -> 10% (90k -> 10k) -> "dropped".
			Turn: 2, StepIndex: 3, Model: "gemini-4-carbon",
			UncachedInputTokens: 90_000, CacheReadTokens: 10_000, ContextTokens: 100_000,
			CacheHitPercent: 10.0, Timestamp: timestamppb.New(base.Add(60 * time.Second)),
		},
		{
			// 60s later after an anomalous turn: 0 cacheRead on 105k context -> "missed".
			Turn: 3, StepIndex: 5, Model: "gemini-4-carbon",
			UncachedInputTokens: 105_000, CacheReadTokens: 0, ContextTokens: 105_000,
			CacheHitPercent: 0, Timestamp: timestamppb.New(base.Add(120 * time.Second)),
		},
		{
			// Rebuild warm cache at 100k.
			Turn: 4, StepIndex: 7, Model: "gemini-4-carbon",
			UncachedInputTokens: 10_000, CacheReadTokens: 90_000, ContextTokens: 100_000,
			CacheHitPercent: 90.0, Timestamp: timestamppb.New(base.Add(150 * time.Second)),
		},
		{
			// Intentional compaction drops context from 100k -> 30k (>28% and >30k drop): MUST NOT flag anomaly!
			Turn: 5, StepIndex: 9, Model: "gemini-4-carbon",
			UncachedInputTokens: 30_000, CacheReadTokens: 0, ContextTokens: 30_000,
			CacheHitPercent: 0, Timestamp: timestamppb.New(base.Add(180 * time.Second)),
		},
	}
	cnt, lastCause, _ := annotateTurnCacheAnomalies(turns, nil)
	if cnt != 2 || turns[1].CacheAnomaly != "dropped" || turns[2].CacheAnomaly != "missed" || turns[4].CacheAnomaly != "" || lastCause != "missed" {
		t.Fatalf("anomaly classification mismatch: cnt=%d last=%q a1=%q a2=%q a4=%q",
			cnt, lastCause, turns[1].CacheAnomaly, turns[2].CacheAnomaly, turns[4].CacheAnomaly)
	}

	// 4. SessionCacheStatus under_threshold & unknown.
	under := buildCacheStatus(2500, base, 0, 0, 0, false, "", 0, "", base.Add(10*time.Second))
	if under.Warmth != "under_threshold" {
		t.Fatalf("under.Warmth = %q, want under_threshold", under.Warmth)
	}
	unk := buildCacheStatus(0, time.Time{}, 0, 0, 0, false, "", 0, "", base)
	if unk.Warmth != "unknown" || unk.UnavailableReason == "" {
		t.Fatalf("unk = %+v, want unknown with explicit reason", unk)
	}
}

func TestComputeStatsFromEventsACPAndMerged(t *testing.T) {
	t0 := time.Date(2026, 11, 30, 13, 0, 0, 0, time.UTC)
	// In ACP, Usage.InputTokens is total prompt tokens (uncached + CacheReadTokens + CacheWriteTokens).
	evs := []*sessionv1.SessionEvent{
		{
			Seq: 1, Ts: timestamppb.New(t0),
			Kind: &sessionv1.SessionEvent_TurnStarted{TurnStarted: &sessionv1.TurnStarted{Turn: 1}},
		},
		{
			Seq: 2, Ts: timestamppb.New(t0.Add(5 * time.Second)),
			Kind: &sessionv1.SessionEvent_TurnCompleted{
				TurnCompleted: &sessionv1.TurnCompleted{
					Turn: 1,
					Usage: &sessionv1.Usage{
						InputTokens:     50_000, // 10k uncached + 40k cacheRead
						CacheReadTokens: 40_000,
						OutputTokens:    500,
						ThinkingTokens:  100,
						TtftMs:          400,
						StreamingMs:     2500,
					},
				},
			},
		},
		{
			// Keepalive warmup 4 minutes later refreshes the 5-minute cache TTL!
			Seq: 3, Ts: timestamppb.New(t0.Add(240 * time.Second)),
			Kind: &sessionv1.SessionEvent_CacheWarmup{
				CacheWarmup: &sessionv1.CacheWarmupEvent{
					Auto: true,
					Hit:  true,
					Usage: &sessionv1.Usage{
						InputTokens:  50_000,
						OutputTokens: 5,
					},
				},
			},
		},
	}

	// At t0 + 270s (30s after warmup), warmth must be "hot" (<60s since warmup) and InputTokens not double-counted.
	st := ComputeStatsFromEvents("s_acp_1", "claude-sonnet-5-5", evs, nil, "", true, t0.Add(270*time.Second))
	if st.Source != "acp" || st.UncachedInputTokens != 10_000 || st.CacheReadTokens != 40_000 || st.ContextUsedTokens != 50_000 {
		t.Fatalf("ACP stats mismatch: %+v", st)
	}
	if st.CacheHitPercent != 80.0 || st.ContextMaxTokens != 200_000 {
		t.Fatalf("ACP cacheHit=%v max=%d", st.CacheHitPercent, st.ContextMaxTokens)
	}
	if st.WarmupCount != 1 || st.WarmupInputTokens != 50_000 || st.WarmupOutputTokens != 5 {
		t.Fatalf("ACP warmup counts mismatch: %+v", st)
	}
	if st.CacheStatus.GetWarmth() != "hot" || !st.CacheStatus.GetAutoWarmup() {
		t.Fatalf("expected warmup to keep cache 'hot', got %+v", st.CacheStatus)
	}

	// Merged mode: when providerRef exists in archiveFolders, inherit archive categories/maxTokens.
	archDir := Folder(t.TempDir())
	dbPath := filepath.Join(archDir, "conversations", idMerge+".db")
	_ = os.MkdirAll(filepath.Dir(dbPath), 0o755)
	mdb, err := sql.Open("sqlite", "file:"+dbPath)
	if err != nil {
		t.Fatal(err)
	}
	defer mdb.Close()
	_, err = mdb.Exec(`
		CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB);
		CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
	`)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = mdb.Exec(`INSERT INTO steps VALUES (0, 14, ?), (1, 15, ?)`,
		step(19, 2, "prompt", t0), step(20, 1, "reply", t0.Add(time.Second)))
	_, _ = mdb.Exec(`INSERT INTO gen_metadata VALUES (0, ?)`, encodeGenMetadataBlob(genFixture{
		stepIndices: []int{1},
		modelName:   "claude-sonnet-5-5",
		inTok:       10_000,
		cacheRead:   40_000,
		outTok:      500,
		maxTok:      200_000,
		usedTok:     50_000,
		categories: []rawCategoryGroup{
			{label: "System Prompt", tokens: 20_000},
			{label: "Chat Messages", tokens: 30_000},
		},
	}))

	merged := ComputeStatsFromEvents("s_acp_merged", "", evs, []string{archDir}, idMerge, false, t0.Add(270*time.Second))
	if merged.Source != "merged" || len(merged.ContextCategories) != 2 || merged.Model != "claude-sonnet-5-5" {
		t.Fatalf("merged stats mismatch: %+v", merged)
	}
}

func assertUTF16Match(t *testing.T, snippet string, matchIndex, matchLength uint32, wantLower string) {
	t.Helper()
	units := utf16.Encode([]rune(snippet))
	end := int(matchIndex + matchLength)
	if int(matchIndex) < 0 || end > len(units) {
		t.Fatalf("UTF-16 slice [%d:%d] out of range (len=%d) for %q", matchIndex, end, len(units), snippet)
	}
	got := string(utf16.Decode(units[matchIndex:end]))
	if strings.ToLower(got) != strings.ToLower(wantLower) {
		t.Fatalf("UTF-16 slice = %q, want case-insensitive %q in snippet %q", got, wantLower, snippet)
	}
}

func TestSearchArchiveAndSearchSessionEvents(t *testing.T) {
	dir := Folder(t.TempDir())
	t0 := time.Date(2026, 11, 30, 14, 0, 0, 0, time.UTC)

	// Session idCode: transcript with emoji + CJK prompt, fenced code, shell command, and tool output.
	trLines := []string{
		`{"type":"SYSTEM_MESSAGE","workspaces":[{"uri":"file:///workspace/search-demo"}]}`,
		`{"type":"USER_INPUT","source":"USER_EXPLICIT","step_index":0,"content":"<USER_REQUEST>🚀 请检查 AlphaTokenValidator 的边界条件</USER_REQUEST>","created_at":"2026-11-30T14:00:00Z"}`,
		"{\"type\":\"PLANNER_RESPONSE\",\"step_index\":1,\"response\":\"Here is the fix in prose MentionedProseMarker and code:\\n```go\\nfunc VerifyQuantumSignature(sig []byte) bool { return len(sig) == 64 }\\n```\",\"tool_calls\":[{\"call_id\":\"cmd-1\",\"name\":\"run_command\",\"args\":{\"CommandLine\":\"pytest tests/test_quantum_gate.py -k smoke\"}}],\"created_at\":\"2026-11-30T14:00:10Z\"}",
		`{"type":"GENERIC","step_index":2,"content":"Created At: 2026-11-30T14:00:11Z\nCompleted At: 2026-11-30T14:00:12Z\nCommand output:\ncollected 1 item — QuantumSentinelPassed in 0.03s"}`,
	}
	write(t, filepath.Join(dir, "brain", idCode, ".system_generated", "logs", "transcript_full.jsonl"),
		strings.Join(trLines, "\n")+"\n")

	_, readEvs, err := Read(dir, idCode)
	if err != nil {
		t.Fatalf("Read(idCode) error: %v", err)
	}

	// 1. Prompt hit with astral emoji 🚀 (2 UTF-16 code units) + CJK before match.
	promptHits := SearchArchive([]string{dir}, "alphatokenvalidator", "text", 10, nil)
	if len(promptHits) != 1 || promptHits[0].Kind != "prompt" || promptHits[0].Turn != 1 {
		t.Fatalf("promptHits = %+v", promptHits)
	}
	assertUTF16Match(t, promptHits[0].Snippet, promptHits[0].MatchIndex, promptHits[0].MatchLength, "AlphaTokenValidator")
	if readEvs[promptHits[0].EventSeq-1].GetUserMessage() == nil {
		t.Fatalf("EventSeq %d did not point to UserMessage", promptHits[0].EventSeq)
	}

	// 2. Scope filtering: "code" finds fenced code, command, and output, and skips prose-only matches.
	if proseInCode := SearchArchive([]string{dir}, "MentionedProseMarker", "code", 10, nil); len(proseInCode) != 0 {
		t.Fatalf("expected 0 hits for prose marker in scope=code, got %+v", proseInCode)
	}
	if codeInText := SearchArchive([]string{dir}, "test_quantum_gate.py", "text", 10, nil); len(codeInText) != 0 {
		t.Fatalf("expected 0 hits for shell command in scope=text, got %+v", codeInText)
	}

	codeHits := SearchArchive([]string{dir}, "VerifyQuantumSignature", "code", 10, nil)
	if len(codeHits) != 1 || codeHits[0].Kind != "code" {
		t.Fatalf("codeHits = %+v", codeHits)
	}
	assertUTF16Match(t, codeHits[0].Snippet, codeHits[0].MatchIndex, codeHits[0].MatchLength, "VerifyQuantumSignature")
	if readEvs[codeHits[0].EventSeq-1].GetAgentMessage() == nil {
		t.Fatalf("code hit EventSeq %d did not point to AgentMessage", codeHits[0].EventSeq)
	}

	cmdHits := SearchArchive([]string{dir}, "test_quantum_gate.py", "code", 10, nil)
	if len(cmdHits) != 1 || cmdHits[0].Kind != "command" {
		t.Fatalf("cmdHits = %+v", cmdHits)
	}
	assertUTF16Match(t, cmdHits[0].Snippet, cmdHits[0].MatchIndex, cmdHits[0].MatchLength, "test_quantum_gate.py")
	if readEvs[cmdHits[0].EventSeq-1].GetToolCall() == nil {
		t.Fatalf("cmd hit EventSeq %d did not point to ToolCall", cmdHits[0].EventSeq)
	}

	outHits := SearchArchive([]string{dir}, "QuantumSentinelPassed", "code", 10, nil)
	if len(outHits) != 1 || outHits[0].Kind != "output" {
		t.Fatalf("outHits = %+v", outHits)
	}
	assertUTF16Match(t, outHits[0].Snippet, outHits[0].MatchIndex, outHits[0].MatchLength, "QuantumSentinelPassed")
	if readEvs[outHits[0].EventSeq-1].GetToolResult() == nil {
		t.Fatalf("output hit EventSeq %d did not point to ToolResult", outHits[0].EventSeq)
	}

	// 3. excludeIDs skips excluded sessions.
	if ex := SearchArchive([]string{dir}, "VerifyQuantumSignature", "all", 10, map[string]bool{idCode: true}); len(ex) != 0 {
		t.Fatalf("expected excluded session to be skipped, got %+v", ex)
	}

	// 4. SearchSessionEvents on Aide-managed session events.
	aideSess := &sessionv1.Session{
		SessionId: "s_managed_99",
		Title:     "Managed Antigravity Session",
		UpdatedAt: timestamppb.New(t0),
	}
	managedEvs := []*sessionv1.SessionEvent{
		{Seq: 1, Ts: timestamppb.New(t0), Kind: &sessionv1.SessionEvent_UserMessage{UserMessage: &sessionv1.UserMessage{Text: "Optimize MatrixKernel"}}},
		{Seq: 2, Ts: timestamppb.New(t0.Add(time.Second)), Kind: &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: "Updated:\n```rust\npub fn matrix_kernel_fast() {}\n```"}}},
		{Seq: 3, Ts: timestamppb.New(t0.Add(2 * time.Second)), Kind: &sessionv1.SessionEvent_ToolCall{ToolCall: &sessionv1.ToolCall{CallId: "c1", Kind: "shell", Name: "run_command", Summary: `{"command":"cargo bench matrix_kernel_fast"}`}}},
	}
	mHits := SearchSessionEvents(aideSess, managedEvs, "matrix_kernel_fast", "code", 5)
	if len(mHits) != 2 || mHits[0].IsAppSession || mHits[0].Kind != "command" || mHits[0].EventSeq != 3 || mHits[1].Kind != "code" || mHits[1].EventSeq != 2 {
		t.Fatalf("SearchSessionEvents hits = %+v", mHits)
	}
}
