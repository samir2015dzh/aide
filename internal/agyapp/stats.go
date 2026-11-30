package agyapp

import (
	"math"
	"regexp"
	"slices"
	"strings"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

const (
	defaultCacheTTLSec         = 300
	minCacheableContextTokens  = 4000
	shortIntervalMaxGapMs      = 180_000
	compactionKeepRatioCeiling = 0.72 // >28% drop
	compactionMinDropTokens    = 30_000
)

type pricingRate struct {
	input      float64
	cacheRead  float64
	cacheWrite float64
	output     float64
}

var (
	parensStripRE  = regexp.MustCompile(`\([^)]*\)`)
	claudeVerDotRE = regexp.MustCompile(`(claude-(?:opus|sonnet|haiku)-\d+)\.(\d+)`)
	claudeMatchRE  = regexp.MustCompile(`(?i)claude[\s-]*(opus|sonnet|haiku)[\s-]*(\d+)[.-](\d+)`)
	geminiFlashRE  = regexp.MustCompile(`(?i)gemini[\s-]*(\d+(?:\.\d+)?)[\s-]*flash`)
	effortSuffixRE = regexp.MustCompile(`-(?:low|medium|high|xhigh|extra-high|max|minimal|thinking)$`)
)

// EstimateModelContextWindow returns the context window token capacity for
// model following agy-powertools lib/model-context.mjs.
func EstimateModelContextWindow(model string) uint64 {
	id := strings.TrimSpace(model)
	if idx := strings.LastIndex(id, "::"); idx >= 0 {
		id = id[idx+2:]
	}
	if idx := strings.LastIndexByte(id, '/'); idx >= 0 {
		id = id[idx+1:]
	}
	lowerRaw := strings.ToLower(id)
	id = strings.TrimSpace(parensStripRE.ReplaceAllString(id, ""))
	norm := strings.ToLower(strings.Join(strings.Fields(id), "-"))

	if strings.HasPrefix(norm, "orchestrator") || strings.Contains(lowerRaw, "orchestrator") {
		if strings.Contains(lowerRaw, "claude") {
			return 200_000
		}
		return 1_000_000
	}

	switch {
	case hasModelPrefix(norm, "gemini", "gpt-6", "gpt-5.4", "gpt-4.1"):
		return 1_000_000
	case hasModelPrefix(norm, "gpt-5"):
		return 400_000
	case hasModelPrefix(norm, "claude", "o3", "o4", "glm-5", "qwen3", "kimi"):
		return 200_000
	case hasModelPrefix(norm, "deepseek", "gpt-4o", "glm", "qwen", "minimax"):
		return 128_000
	default:
		return 200_000
	}
}

func hasModelPrefix(norm string, prefixes ...string) bool {
	for _, p := range prefixes {
		if norm == p {
			return true
		}
		if strings.HasPrefix(norm, p) {
			next := norm[len(p)]
			if next == '-' || next == '_' || next == '.' || next == ':' {
				return true
			}
			// Also match e.g. gemini4 / qwen2 where digit immediately follows family name.
			if (p == "gemini" || p == "claude" || p == "deepseek" || p == "qwen") && next >= '0' && next <= '9' {
				return true
			}
		}
	}
	return false
}

func normalizeModelPricingKey(rawModel string) string {
	raw := strings.TrimSpace(rawModel)
	if raw == "" {
		return ""
	}
	if idx := strings.LastIndex(raw, "::"); idx >= 0 {
		raw = raw[idx+2:]
	}
	if idx := strings.LastIndexByte(raw, '/'); idx >= 0 {
		raw = raw[idx+1:]
	}
	lowerRaw := strings.ToLower(raw)
	if strings.Contains(lowerRaw, "orchestrator") {
		if m := claudeMatchRE.FindStringSubmatch(raw); m != nil {
			return "claude-" + strings.ToLower(m[1]) + "-" + m[2] + "-" + m[3]
		}
		if m := geminiFlashRE.FindStringSubmatch(raw); m != nil {
			return "gemini-" + m[1] + "-flash"
		}
		switch {
		case strings.Contains(lowerRaw, "hydrogen"):
			return "gemini-4-hydrogen"
		case strings.Contains(lowerRaw, "neon"):
			return "gemini-4-neon"
		case strings.Contains(lowerRaw, "argon"):
			return "gemini-4-argon"
		default:
			return "gemini-4-carbon"
		}
	}
	cleaned := strings.ToLower(strings.TrimSpace(parensStripRE.ReplaceAllString(raw, "")))
	cleaned = strings.Join(strings.Fields(cleaned), "-")
	cleaned = claudeVerDotRE.ReplaceAllString(cleaned, "$1-$2")
	cleaned = effortSuffixRE.ReplaceAllString(cleaned, "")
	return cleaned
}

func lookupPricingRate(model string) (pricingRate, bool) {
	key := normalizeModelPricingKey(model)
	if key == "" {
		return pricingRate{}, false
	}

	exactPrefixTable := []struct {
		prefix string
		rate   pricingRate
	}{
		{"gemini-4-carbon", pricingRate{input: 4.0, cacheRead: 0.2, cacheWrite: 4.0, output: 20.0}},
		{"gemini-4-argon", pricingRate{input: 4.0, cacheRead: 0.2, cacheWrite: 4.0, output: 20.0}},
		{"gemini-4-neon", pricingRate{input: 3.0, cacheRead: 0.15, cacheWrite: 3.0, output: 15.0}},
		{"gemini-4-hydrogen", pricingRate{input: 1.5, cacheRead: 0.075, cacheWrite: 1.5, output: 7.5}},
		{"claude-opus-5-5", pricingRate{input: 4.0, cacheRead: 0.2, cacheWrite: 5.0, output: 20.0}},
		{"claude-sonnet-5-5", pricingRate{input: 2.0, cacheRead: 0.1, cacheWrite: 2.5, output: 10.0}},
		{"claude-haiku-5-5", pricingRate{input: 0.10, cacheRead: 0.01, cacheWrite: 0.125, output: 0.50}},
		{"claude-opus-4-6", pricingRate{input: 5.0, cacheRead: 0.5, cacheWrite: 6.25, output: 25.0}},
		{"claude-opus-4-5", pricingRate{input: 5.0, cacheRead: 0.5, cacheWrite: 6.25, output: 25.0}},
		{"claude-sonnet-4", pricingRate{input: 3.0, cacheRead: 0.3, cacheWrite: 3.75, output: 15.0}},
	}
	for _, item := range exactPrefixTable {
		if key == item.prefix || strings.HasPrefix(key, item.prefix+"-") || strings.HasPrefix(key, item.prefix+".") {
			return item.rate, true
		}
	}
	if strings.HasPrefix(key, "gemini-") && strings.Contains(key, "flash") {
		return pricingRate{input: 0.30, cacheRead: 0.03, cacheWrite: 0.30, output: 2.50}, true
	}
	if strings.HasPrefix(key, "gemini-3") || strings.HasPrefix(key, "gemini-2.5-pro") {
		return pricingRate{input: 2.0, cacheRead: 0.2, cacheWrite: 2.0, output: 12.0}, true
	}
	return pricingRate{}, false
}

// EstimateReferenceCost computes standard API reference USD cost from token
// counts using agy-powertools lib/pricing.mjs rates (including cacheRead and
// cacheWrite rates). Returns (0, false) when the model has no known rate.
func EstimateReferenceCost(model string, uncachedIn, cacheRead, cacheWrite, out uint64) (float64, bool) {
	rate, ok := lookupPricingRate(model)
	if !ok {
		return 0, false
	}
	usd := (float64(uncachedIn)*rate.input +
		float64(cacheRead)*rate.cacheRead +
		float64(cacheWrite)*rate.cacheWrite +
		float64(out)*rate.output) / 1e6
	return usd, true
}

// ReadStats reads and computes detailed AntigravitySessionStats for one
// conversation in folder.
func ReadStats(folder, id string, now time.Time) (*sessionv1.AntigravitySessionStats, error) {
	_, _, stats, err := ReadDetailed(folder, id, now)
	return stats, err
}

// speedSample represents one non-auxiliary LLM decode request for speed & IQR calculation.
type speedSample struct {
	outputTokens  uint64
	ttftMs        uint64
	hasTtft       bool
	streamingMs   uint64
	hasStreaming  bool
	durationMs    uint64
	tpsDurationMs uint64
	tps           float64
	wholeTps      float64
	isStreamed    bool
}

func isBufferedTailFlush(outputTokens, streamingMs, durationMs uint64, hasStreaming bool) bool {
	return durationMs > 0 &&
		hasStreaming &&
		streamingMs < 1500 &&
		float64(streamingMs)/float64(durationMs) < 0.06 &&
		outputTokens >= 500
}

func computeSpeedSample(outputTokens, ttftMs, streamingMs, explicitDurMs uint64, hasTtft, hasStreaming bool) speedSample {
	durMs := explicitDurMs
	if durMs == 0 && hasTtft && hasStreaming {
		durMs = ttftMs + streamingMs
	}
	buffered := isBufferedTailFlush(outputTokens, streamingMs, durMs, hasStreaming)
	isStreamed := hasStreaming && streamingMs >= 500 && outputTokens >= 20 && !buffered
	tpsDur := durMs
	if isStreamed {
		tpsDur = streamingMs
	}
	var tps, wholeTps float64
	if outputTokens > 0 && tpsDur > 0 {
		tps = round1(float64(outputTokens) * 1000.0 / float64(tpsDur))
	}
	if outputTokens > 0 && durMs > 0 {
		wholeTps = round1(float64(outputTokens) * 1000.0 / float64(durMs))
	}
	return speedSample{
		outputTokens:  outputTokens,
		ttftMs:        ttftMs,
		hasTtft:       hasTtft,
		streamingMs:   streamingMs,
		hasStreaming:  hasStreaming,
		durationMs:    durMs,
		tpsDurationMs: tpsDur,
		tps:           tps,
		wholeTps:      wholeTps,
		isStreamed:    isStreamed,
	}
}

func robustPeakTps(samples []speedSample) float64 {
	var valid []speedSample
	for _, s := range samples {
		if s.outputTokens > 0 && s.tps > 0 && !math.IsNaN(s.tps) && !math.IsInf(s.tps, 0) {
			valid = append(valid, s)
		}
	}
	if len(valid) == 0 {
		return 0
	}
	var sustained []speedSample
	for _, s := range valid {
		if s.hasStreaming && s.streamingMs >= 3000 && s.outputTokens >= 100 && s.isStreamed {
			sustained = append(sustained, s)
		}
	}
	pool := valid
	if len(sustained) > 0 {
		pool = sustained
	}
	maxOf := func(list []speedSample) float64 {
		peak := 0.0
		for _, it := range list {
			if it.tps > peak {
				peak = it.tps
			}
		}
		return peak
	}
	if len(pool) < 5 {
		return maxOf(pool)
	}

	sorted := make([]float64, len(pool))
	for i, it := range pool {
		sorted[i] = it.tps
	}
	slices.Sort(sorted)
	quantile := func(p float64) float64 {
		pos := float64(len(sorted)-1) * p
		lo := int(math.Floor(pos))
		hi := int(math.Ceil(pos))
		if lo == hi {
			return sorted[lo]
		}
		return sorted[lo] + (sorted[hi]-sorted[lo])*(pos-float64(lo))
	}
	q1 := quantile(0.25)
	q3 := quantile(0.75)
	fence := max(q3+1.5*(q3-q1), q3*1.25)

	var accepted []speedSample
	for _, it := range pool {
		if it.tps <= fence || (it.wholeTps > 0 && it.wholeTps >= it.tps*0.5) {
			accepted = append(accepted, it)
		}
	}
	if len(accepted) > 0 {
		return maxOf(accepted)
	}
	return sorted[len(sorted)-1]
}

// Largest-Remainder (Hamilton) apportionment preserving exact sum == usedTokens.
func apportionContextCategories(usedTokens uint64, raw []rawCategoryGroup) []*sessionv1.ContextCategoryStat {
	if usedTokens == 0 || len(raw) == 0 {
		return nil
	}
	var expanded []rawCategoryGroup
	for _, g := range raw {
		if g.label == "System Prompt" {
			var skillsTok uint64
			for _, ch := range g.children {
				if strings.EqualFold(ch.label, "skills") && ch.tokens > 0 {
					skillsTok = ch.tokens
					break
				}
			}
			if skillsTok > 0 {
				remSys := uint64(0)
				if g.tokens > skillsTok {
					remSys = g.tokens - skillsTok
				}
				if remSys > 0 {
					expanded = append(expanded, rawCategoryGroup{key: g.key, label: g.label, tokens: remSys})
				}
				expanded = append(expanded, rawCategoryGroup{key: "skills", label: "Skills", tokens: skillsTok})
				continue
			}
		}
		if g.tokens > 0 {
			expanded = append(expanded, g)
		}
	}
	if len(expanded) == 0 {
		return nil
	}

	var totalRaw uint64
	for _, g := range expanded {
		totalRaw += g.tokens
	}
	if totalRaw == 0 {
		return nil
	}

	type remEntry struct {
		idx int
		rem float64
	}
	counts := make([]uint64, len(expanded))
	rems := make([]remEntry, len(expanded))
	var floorSum uint64
	for i, g := range expanded {
		exact := float64(usedTokens) * float64(g.tokens) / float64(totalRaw)
		fl := uint64(math.Floor(exact))
		counts[i] = fl
		floorSum += fl
		rems[i] = remEntry{idx: i, rem: exact - float64(fl)}
	}
	slices.SortFunc(rems, func(a, b remEntry) int {
		if a.rem != b.rem {
			if b.rem > a.rem {
				return 1
			}
			return -1
		}
		return a.idx - b.idx
	})
	if usedTokens > floorSum {
		left := usedTokens - floorSum
		for i := uint64(0); i < left; i++ {
			target := rems[int(i)%len(rems)].idx
			counts[target]++
		}
	}

	out := make([]*sessionv1.ContextCategoryStat, 0, len(expanded))
	for i, g := range expanded {
		key := g.key
		if key == "" {
			key = strings.ToLower(strings.ReplaceAll(g.label, " ", "_"))
		}
		out = append(out, &sessionv1.ContextCategoryStat{
			Key:       key,
			Label:     g.label,
			Tokens:    counts[i],
			Estimated: true,
		})
	}
	return out
}

type anomalyResult struct {
	kind         string
	gapMs        uint64
	wastedTokens uint64
}

// annotateTurnCacheAnomalies flags short-interval (<= 180s) cache drops ("cleared",
// "dropped", "missed") across turns per model, resetting on compaction.
func annotateTurnCacheAnomalies(turns []*sessionv1.AntigravityTurnStat, compactionSteps map[uint32]bool) (count uint32, lastCause string, lastWasted uint64) {
	if len(turns) == 0 {
		return 0, "", 0
	}
	cachedModels := map[string]bool{}
	for _, t := range turns {
		if t.CacheReadTokens > 0 {
			cachedModels[normalizeModelPricingKey(t.Model)] = true
		}
	}

	type prevState struct {
		tsMs      int64
		hasTs     bool
		cache     uint64
		hit       float64
		totalIn   uint64
		anomalous bool
	}
	lastByModel := map[string]prevState{}
	var prevContextByModel = map[string]uint64{}

	for _, t := range turns {
		mKey := normalizeModelPricingKey(t.Model)
		if mKey == "" {
			mKey = "__default__"
		}
		curTotalIn := t.UncachedInputTokens + t.CacheReadTokens + t.CacheWriteTokens
		if t.ContextTokens > curTotalIn {
			curTotalIn = t.ContextTokens
		}

		// Reset anomaly baseline if a compaction occurred before/at this turn.
		if prevCtx := prevContextByModel[mKey]; prevCtx > 0 &&
			float64(curTotalIn) < float64(prevCtx)*compactionKeepRatioCeiling &&
			prevCtx > curTotalIn && prevCtx-curTotalIn > compactionMinDropTokens {
			delete(lastByModel, mKey)
		}
		if compactionSteps[t.StepIndex] {
			delete(lastByModel, mKey)
		}
		if curTotalIn > 0 {
			prevContextByModel[mKey] = curTotalIn
		}

		var tsMs int64
		hasTs := t.Timestamp != nil && t.Timestamp.AsTime().Unix() > 0
		if hasTs {
			tsMs = t.Timestamp.AsTime().UnixMilli()
		}

		prev, hasPrev := lastByModel[mKey]
		anomalous := false
		if hasPrev && hasTs && prev.hasTs && curTotalIn >= 4000 && float64(curTotalIn) >= float64(prev.totalIn)*0.6 {
			diffMs := tsMs - prev.tsMs
			if diffMs >= 0 && diffMs <= shortIntervalMaxGapMs {
				t.GapMs = uint64(diffMs)
				curHit := t.CacheHitPercent
				if prev.cache >= 4000 && prev.hit >= 50.0 {
					if t.CacheReadTokens == 0 {
						t.CacheAnomaly = "cleared"
						anomalous = true
						lastWasted = prev.cache
					} else if prev.hit-curHit >= 40.0 && curHit < 20.0 && float64(t.CacheReadTokens) < float64(prev.cache)*0.5 {
						t.CacheAnomaly = "dropped"
						anomalous = true
						lastWasted = prev.cache - t.CacheReadTokens
					}
				} else if t.CacheReadTokens == 0 && cachedModels[mKey] && (prev.anomalous || prev.totalIn >= 16000) {
					t.CacheAnomaly = "missed"
					anomalous = true
					lastWasted = t.UncachedInputTokens
				}
				if anomalous {
					count++
					lastCause = t.CacheAnomaly
				}
			} else if diffMs > 0 {
				t.GapMs = uint64(diffMs)
			}
		}

		if curTotalIn >= 2000 && hasTs {
			lastByModel[mKey] = prevState{
				tsMs:      tsMs,
				hasTs:     true,
				cache:     t.CacheReadTokens,
				hit:       t.CacheHitPercent,
				totalIn:   curTotalIn,
				anomalous: anomalous,
			}
		}
	}
	return count, lastCause, lastWasted
}

func buildCacheStatus(
	contextTokens uint64,
	lastReqAt time.Time,
	warmupCount uint32,
	warmupIn, warmupOut uint64,
	autoWarmup bool,
	lastDropCause string,
	lastDropWasted uint64,
	unavailableReason string,
	now time.Time,
) *sessionv1.SessionCacheStatus {
	if now.IsZero() {
		now = time.Now()
	}
	cs := &sessionv1.SessionCacheStatus{
		TtlSeconds:           defaultCacheTTLSec,
		ContextTokens:        contextTokens,
		WarmupCount:          warmupCount,
		WarmupInputTokens:    warmupIn,
		WarmupOutputTokens:   warmupOut,
		AutoWarmup:           autoWarmup,
		LastDropCause:        lastDropCause,
		LastDropWastedTokens: lastDropWasted,
	}
	if !lastReqAt.IsZero() {
		cs.LastRequestAt = timestamppb.New(lastReqAt)
	}
	if contextTokens == 0 && lastReqAt.IsZero() {
		cs.Warmth = "unknown"
		if unavailableReason != "" {
			cs.UnavailableReason = unavailableReason
		} else {
			cs.UnavailableReason = "no token usage or request timestamp recorded yet"
		}
		return cs
	}
	if contextTokens > 0 && contextTokens < minCacheableContextTokens {
		cs.Warmth = "under_threshold"
		return cs
	}
	if lastReqAt.IsZero() {
		cs.Warmth = "unknown"
		cs.UnavailableReason = "request timestamp unavailable in archive"
		return cs
	}

	expiresAt := lastReqAt.Add(defaultCacheTTLSec * time.Second)
	cs.ExpiresAt = timestamppb.New(expiresAt)
	idleSec := now.Sub(lastReqAt).Seconds()
	if idleSec < 0 {
		idleSec = 0
	}
	switch {
	case idleSec < 60:
		cs.Warmth = "hot"
	case idleSec < defaultCacheTTLSec:
		cs.Warmth = "warm"
	default:
		cs.Warmth = "cold"
	}
	return cs
}

func buildArchiveStats(c *conv, now time.Time) *sessionv1.AntigravitySessionStats {
	if now.IsZero() {
		now = time.Now()
	}
	src := ""
	switch c.source {
	case "db":
		src = "archive_db"
	case "transcript":
		src = "archive_transcript"
	}
	stats := &sessionv1.AntigravitySessionStats{
		SessionId: c.id,
		Source:    src,
		Model:     c.model,
	}
	if c.source == "" {
		stats.CacheStatus = buildCacheStatus(0, time.Time{}, 0, 0, 0, false, "", 0, c.err, now)
		return stats
	}

	compactionStepMap := map[uint32]bool{}
	var latestActiveCheckpoint *dbCompactionRecord
	if c.dbData != nil {
		for i := range c.dbData.compactions {
			cp := &c.dbData.compactions[i]
			cs := &sessionv1.CompactionCheckpointStat{
				StepIndex:        uint32(max(0, cp.stepIdx)),
				Active:           cp.active,
				SummaryTokensEst: cp.summaryTokens,
			}
			if !cp.at.IsZero() {
				cs.Timestamp = timestamppb.New(cp.at)
			}
			stats.Compactions = append(stats.Compactions, cs)
			compactionStepMap[uint32(max(0, cp.stepIdx))] = true
			if cp.active {
				latestActiveCheckpoint = cp
			}
		}
	}

	hasDBGenerations := false
	if c.dbData != nil {
		for _, g := range c.dbData.generations {
			if g.inputTokens+g.cacheReadTokens+g.cacheWriteTokens+g.outputTokens+g.thinkingTokens > 0 ||
				g.context != nil || g.hasTtft || g.hasStreaming {
				hasDBGenerations = true
				break
			}
		}
	}
	var (
		speedSamples []speedSample
		ttftSum      uint64
		ttftCount    uint64
		totalStreamO uint64
		totalStreamD uint64
		lastReqAt    time.Time
		implicitComp uint32
	)

	if hasDBGenerations {
		stats.Turns, speedSamples, ttftSum, ttftCount, totalStreamO, totalStreamD, lastReqAt, implicitComp = buildTurnsFromDBGenerations(c)

		// Latest landed generation context snapshot + Hamilton category apportionment.
		var latestGen *dbGenRecord
		for i := range c.dbData.generations {
			g := &c.dbData.generations[i]
			if g.inputTokens+g.cacheReadTokens > 0 || (g.context != nil && len(g.stepIndices) > 0) {
				latestGen = g
			}
		}
		if latestGen == nil {
			for i := range c.dbData.generations {
				if c.dbData.generations[i].context != nil {
					latestGen = &c.dbData.generations[i]
				}
			}
		}
		if latestGen != nil {
			if latestGen.modelName != "" {
				stats.Model = latestGen.modelName
			}
			usedTok := latestGen.inputTokens + latestGen.cacheReadTokens + latestGen.cacheWriteTokens
			if usedTok == 0 && latestGen.context != nil {
				usedTok = latestGen.context.usedTokens
			}
			var rawMax uint64
			var rawCats []rawCategoryGroup
			if latestGen.context != nil {
				rawMax = latestGen.context.maxTokens
				rawCats = latestGen.context.categories
			}

			// Adjust for post-compaction pending state if checkpoint sits after latestGen.
			genMaxStep := -1
			for _, si := range latestGen.stepIndices {
				if si > genMaxStep {
					genMaxStep = si
				}
			}
			if latestActiveCheckpoint != nil && genMaxStep >= 0 && latestActiveCheckpoint.stepIdx > genMaxStep && usedTok > 0 {
				summaryEst := latestActiveCheckpoint.summaryTokens
				if summaryEst == 0 {
					summaryEst = min(uint64(math.Round(float64(usedTok)*0.12)), 12000)
				}
				var nonMsg []rawCategoryGroup
				var fixed uint64
				for _, g := range rawCats {
					lbl := strings.ToLower(strings.TrimSpace(g.label))
					if lbl == "messages" || lbl == "chat messages" {
						continue
					}
					nonMsg = append(nonMsg, g)
					fixed += g.tokens
				}
				if len(nonMsg) == 0 {
					fixed = min(uint64(math.Round(float64(usedTok)*0.12)), 18000)
				}
				if fixed+summaryEst < usedTok {
					usedTok = fixed + summaryEst
					if len(nonMsg) > 0 {
						rawCats = append(nonMsg, rawCategoryGroup{
							key:    "messages-compacted",
							label:  "Chat Messages",
							tokens: summaryEst,
						})
					} else {
						rawCats = nil
					}
				}
			}

			stats.ContextUsedTokens = usedTok
			if rawMax > 0 && usedTok <= rawMax {
				stats.ContextMaxTokens = rawMax
			} else if stats.Model != "" {
				stats.ContextMaxTokens = EstimateModelContextWindow(stats.Model)
			}
			stats.ContextCategories = apportionContextCategories(usedTok, rawCats)
		}

		// Include non-covered checkpoint usages in totals (matching session-parser.mjs).
		for _, cpu := range c.dbData.checkpointUsages {
			stats.UncachedInputTokens += cpu.inputTokens
			stats.CacheReadTokens += cpu.cacheReadTokens
			stats.OutputTokens += cpu.outputTokens
			stats.ThinkingTokens += cpu.thinkingTokens
			if usd, ok := EstimateReferenceCost(cpu.modelName, cpu.inputTokens, cpu.cacheReadTokens, 0, cpu.outputTokens); ok {
				stats.ReferenceCostUsd += usd
			}
		}
	} else if c.trData != nil && len(c.trData.turns) > 0 {
		stats.Turns, lastReqAt, implicitComp = buildTurnsFromTranscript(c.trData, c.dbData)
		if stats.Model == "" && c.trData.model != "" {
			stats.Model = c.trData.model
		}
		if len(stats.Turns) > 0 {
			last := stats.Turns[len(stats.Turns)-1]
			stats.ContextUsedTokens = last.ContextTokens
			if stats.Model != "" {
				stats.ContextMaxTokens = EstimateModelContextWindow(stats.Model)
			}
		}
	}

	// Sum per-turn totals.
	for _, ts := range stats.Turns {
		stats.UncachedInputTokens += ts.UncachedInputTokens
		stats.CacheReadTokens += ts.CacheReadTokens
		stats.CacheWriteTokens += ts.CacheWriteTokens
		stats.OutputTokens += ts.OutputTokens
		stats.ThinkingTokens += ts.ThinkingTokens
		stats.ReferenceCostUsd += ts.CostUsd
	}
	totalIn := stats.UncachedInputTokens + stats.CacheReadTokens + stats.CacheWriteTokens
	if totalIn > 0 {
		stats.CacheHitPercent = round1(float64(stats.CacheReadTokens) * 100.0 / float64(totalIn))
	}
	if stats.ContextMaxTokens == 0 && stats.Model != "" && stats.ContextUsedTokens > 0 {
		stats.ContextMaxTokens = EstimateModelContextWindow(stats.Model)
	}
	stats.CompactionCount = max(uint32(len(stats.Compactions)), implicitComp)

	if ttftCount > 0 {
		stats.AvgTtftMs = uint64(math.Round(float64(ttftSum) / float64(ttftCount)))
	}
	if totalStreamD > 0 && totalStreamO > 0 {
		stats.TokensPerSecond = round1(float64(totalStreamO) * 1000.0 / float64(totalStreamD))
	}
	stats.PeakTokensPerSecond = robustPeakTps(speedSamples)

	anomCount, lastCause, lastWasted := annotateTurnCacheAnomalies(stats.Turns, compactionStepMap)
	stats.CacheAnomalyCount = anomCount

	if lastReqAt.IsZero() {
		for i := len(c.items) - 1; i >= 0; i-- {
			if !c.items[i].at.IsZero() {
				lastReqAt = c.items[i].at
				break
			}
		}
	}
	stats.CacheStatus = buildCacheStatus(
		stats.ContextUsedTokens,
		lastReqAt,
		0, 0, 0,
		false,
		lastCause,
		lastWasted,
		"",
		now,
	)
	return stats
}

func buildTurnsFromDBGenerations(c *conv) (
	turns []*sessionv1.AntigravityTurnStat,
	samples []speedSample,
	ttftSum, ttftCount uint64,
	totalOut, totalDur uint64,
	lastReqAt time.Time,
	implicitCompactions uint32,
) {
	// Build user-turn step boundaries from transcript turns when available, else from .db user steps.
	type turnBound struct {
		turnNum   uint32
		stepStart int
		stepEnd   int
		at        time.Time
		gens      []dbGenRecord
	}
	var bounds []turnBound
	if c.trData != nil && len(c.trData.turns) > 0 {
		for _, tr := range c.trData.turns {
			bounds = append(bounds, turnBound{
				turnNum:   uint32(tr.turnNum),
				stepStart: tr.stepStart,
				stepEnd:   tr.stepEnd,
				at:        tr.startedAt,
			})
		}
	} else {
		var userSteps []convItem
		for _, it := range c.dbData.items {
			if it.kind == "user" {
				userSteps = append(userSteps, it)
			}
		}
		for i, u := range userSteps {
			end := math.MaxInt32
			if i+1 < len(userSteps) && userSteps[i+1].stepIdx > u.stepIdx {
				end = userSteps[i+1].stepIdx - 1
			}
			bounds = append(bounds, turnBound{
				turnNum:   uint32(i + 1),
				stepStart: u.stepIdx,
				stepEnd:   end,
				at:        u.at,
			})
		}
	}

	if len(bounds) == 0 {
		for i, g := range c.dbData.generations {
			bounds = append(bounds, turnBound{
				turnNum:   uint32(i + 1),
				stepStart: g.idx,
				stepEnd:   g.idx,
				gens:      []dbGenRecord{g},
			})
		}
	} else {
		// Assign each generation to its owning turn by stepIndices, or sequentially if stepIndices empty.
		unassigned := 0
		for _, g := range c.dbData.generations {
			owner := -1
			for _, si := range g.stepIndices {
				for bi := range bounds {
					if si >= bounds[bi].stepStart && (si <= bounds[bi].stepEnd || bi == len(bounds)-1) {
						if owner < 0 || bi < owner {
							owner = bi
						}
					}
				}
			}
			if owner < 0 {
				if len(g.stepIndices) == 0 && unassigned < len(bounds) {
					owner = unassigned
					unassigned++
				} else {
					owner = len(bounds) - 1
				}
			}
			bounds[owner].gens = append(bounds[owner].gens, g)
		}
	}

	prevUsedByModel := map[string]uint64{}
	fallbackModel := c.model

	for _, b := range bounds {
		if len(b.gens) == 0 {
			continue
		}
		ts := &sessionv1.AntigravityTurnStat{
			Turn:      b.turnNum,
			StepIndex: uint32(max(0, b.stepStart)),
		}
		var (
			turnOut     uint64
			turnDur     uint64
			turnStream  uint64
			firstTtft   uint64
			hasTurnTtft bool
			turnAt      time.Time
		)
		for _, g := range b.gens {
			if g.modelName != "" {
				ts.Model = g.modelName
				fallbackModel = g.modelName
			}
			ts.UncachedInputTokens += g.inputTokens
			ts.CacheReadTokens += g.cacheReadTokens
			ts.CacheWriteTokens += g.cacheWriteTokens
			ts.OutputTokens += g.outputTokens
			ts.ThinkingTokens += g.thinkingTokens

			used := g.inputTokens + g.cacheReadTokens + g.cacheWriteTokens
			if used == 0 && g.context != nil {
				used = g.context.usedTokens
			}
			if used > 0 {
				ts.ContextTokens = used
				mKey := normalizeModelPricingKey(g.modelName)
				if prev := prevUsedByModel[mKey]; prev > 0 &&
					float64(used) < float64(prev)*compactionKeepRatioCeiling &&
					prev > used && prev-used > compactionMinDropTokens {
					implicitCompactions++
				}
				prevUsedByModel[mKey] = used
			}

			mdl := g.modelName
			if mdl == "" {
				mdl = fallbackModel
			}
			if usd, ok := EstimateReferenceCost(mdl, g.inputTokens, g.cacheReadTokens, g.cacheWriteTokens, g.outputTokens); ok {
				ts.CostUsd += usd
			}

			// Timing from gen_metadata or stepTimes.
			var gAt time.Time
			var stepDurMs uint64
			for _, si := range g.stepIndices {
				if st, ok := c.dbData.stepTimes[si]; ok {
					if !st.created.IsZero() && (gAt.IsZero() || st.created.Before(gAt)) {
						gAt = st.created
					}
					endT := st.finished
					if endT.IsZero() {
						endT = st.completed
					}
					if !st.created.IsZero() && !endT.IsZero() && endT.After(st.created) {
						if d := uint64(endT.Sub(st.created).Milliseconds()); d > stepDurMs {
							stepDurMs = d
						}
					}
				}
			}
			if !gAt.IsZero() && (turnAt.IsZero() || gAt.Before(turnAt)) {
				turnAt = gAt
			}
			if !gAt.IsZero() && gAt.After(lastReqAt) {
				lastReqAt = gAt
			}

			if g.hasTtft {
				if !hasTurnTtft {
					firstTtft = g.ttftMs
					hasTurnTtft = true
				}
				if g.outputTokens > 0 {
					ttftSum += g.ttftMs
					ttftCount++
				}
			}
			if g.hasStreaming {
				turnStream += g.streamingMs
			}

			sp := computeSpeedSample(g.outputTokens, g.ttftMs, g.streamingMs, stepDurMs, g.hasTtft, g.hasStreaming)
			if sp.outputTokens > 0 && sp.tpsDurationMs > 0 {
				samples = append(samples, sp)
				turnOut += sp.outputTokens
				turnDur += sp.tpsDurationMs
				totalOut += sp.outputTokens
				totalDur += sp.tpsDurationMs
			}
		}

		if ts.Model == "" {
			ts.Model = fallbackModel
		}
		totIn := ts.UncachedInputTokens + ts.CacheReadTokens + ts.CacheWriteTokens
		if totIn > 0 {
			ts.CacheHitPercent = round1(float64(ts.CacheReadTokens) * 100.0 / float64(totIn))
		}
		if hasTurnTtft {
			ts.TtftMs = firstTtft
		}
		if turnStream > 0 {
			ts.StreamingMs = turnStream
		}
		if turnDur > 0 && turnOut > 0 {
			ts.TokensPerSecond = round1(float64(turnOut) * 1000.0 / float64(turnDur))
		}
		if turnAt.IsZero() {
			turnAt = b.at
		}
		if !turnAt.IsZero() {
			ts.Timestamp = timestamppb.New(turnAt)
			if turnAt.After(lastReqAt) {
				lastReqAt = turnAt
			}
		}
		turns = append(turns, ts)
	}
	return turns, samples, ttftSum, ttftCount, totalOut, totalDur, lastReqAt, implicitCompactions
}

func buildTurnsFromTranscript(tr *trParsed, db *dbParsed) ([]*sessionv1.AntigravityTurnStat, time.Time, uint32) {
	var turns []*sessionv1.AntigravityTurnStat
	var lastReqAt time.Time
	var implicitComp uint32
	prevCtxByModel := map[string]uint64{}
	fallbackModel := tr.model

	for _, t := range tr.turns {
		if len(t.steps) == 0 {
			continue
		}
		ts := &sessionv1.AntigravityTurnStat{
			Turn:      uint32(t.turnNum),
			StepIndex: uint32(max(0, t.stepStart)),
		}
		mdl := t.selectedMdl
		var turnAt time.Time
		for _, ps := range t.steps {
			if ps.model != "" {
				mdl = ps.model
				fallbackModel = ps.model
			}
			ts.UncachedInputTokens += ps.inputTokens
			ts.CacheReadTokens += ps.cacheReadTokens
			ts.CacheWriteTokens += ps.cacheWriteTokens
			ts.OutputTokens += ps.outputTokens
			ts.ThinkingTokens += ps.thinkingTokens

			ctxTok := ps.inputTokens + ps.cacheReadTokens + ps.cacheWriteTokens
			if ctxTok > 0 {
				ts.ContextTokens = ctxTok
				mKey := normalizeModelPricingKey(mdl)
				if prev := prevCtxByModel[mKey]; prev > 0 &&
					float64(ctxTok) < float64(prev)*compactionKeepRatioCeiling &&
					prev > ctxTok && prev-ctxTok > compactionMinDropTokens {
					implicitComp++
				}
				prevCtxByModel[mKey] = ctxTok
			}
			if !ps.at.IsZero() {
				if turnAt.IsZero() {
					turnAt = ps.at
				}
				if ps.at.After(lastReqAt) {
					lastReqAt = ps.at
				}
			}
		}
		if mdl == "" {
			mdl = fallbackModel
		}
		ts.Model = mdl
		totIn := ts.UncachedInputTokens + ts.CacheReadTokens + ts.CacheWriteTokens
		if totIn > 0 {
			ts.CacheHitPercent = round1(float64(ts.CacheReadTokens) * 100.0 / float64(totIn))
		}
		if usd, ok := EstimateReferenceCost(mdl, ts.UncachedInputTokens, ts.CacheReadTokens, ts.CacheWriteTokens, ts.OutputTokens); ok {
			ts.CostUsd = usd
		}
		if turnAt.IsZero() {
			turnAt = t.startedAt
		}
		if !turnAt.IsZero() {
			ts.Timestamp = timestamppb.New(turnAt)
			if turnAt.After(lastReqAt) {
				lastReqAt = turnAt
			}
		}
		if !t.startedAt.IsZero() && !t.completedAt.IsZero() && t.completedAt.After(t.startedAt) && ts.OutputTokens > 0 {
			durMs := uint64(t.completedAt.Sub(t.startedAt).Milliseconds())
			if durMs > 0 {
				ts.TokensPerSecond = round1(float64(ts.OutputTokens) * 1000.0 / float64(durMs))
			}
		}
		_ = db
		turns = append(turns, ts)
	}
	return turns, lastReqAt, implicitComp
}

// ComputeStatsFromEvents computes AntigravitySessionStats (and SessionCacheStatus)
// for an Aide-managed Antigravity session from its SessionEvent log, optionally
// merging local Antigravity archive metadata when providerRef (or sessionID)
// exists in archiveFolders.
func ComputeStatsFromEvents(
	sessionID, model string,
	events []*sessionv1.SessionEvent,
	archiveFolders []string,
	providerRef string,
	autoWarmup bool,
	now time.Time,
) *sessionv1.AntigravitySessionStats {
	if now.IsZero() {
		now = time.Now()
	}

	var archiveStats *sessionv1.AntigravitySessionStats
	refID := strings.TrimSpace(providerRef)
	if refID == "" {
		refID = strings.TrimSpace(sessionID)
	}
	if len(archiveFolders) > 0 && idRE.MatchString(refID) {
		if _, _, st, err := ReadFolders(archiveFolders, refID, now); err == nil && st != nil && st.Source != "" {
			archiveStats = st
		}
	}

	var (
		acpTurns       []*sessionv1.AntigravityTurnStat
		samples        []speedSample
		ttftSum        uint64
		ttftCount      uint64
		totalOut       uint64
		totalDur       uint64
		warmupCount    uint32
		warmupIn       uint64
		warmupOut      uint64
		warmupCostUsd  float64
		lastReqAt      time.Time
		lastTurnStart  time.Time
		implicitComp   uint32
		prevCtxByModel = map[string]uint64{}
		curTurnNum     uint32
	)

	effectiveModel := strings.TrimSpace(model)
	if effectiveModel == "" && archiveStats != nil {
		effectiveModel = archiveStats.Model
	}

	for _, ev := range events {
		if ev == nil {
			continue
		}
		evAt := time.Time{}
		if ev.Ts != nil {
			evAt = ev.Ts.AsTime()
		}

		switch k := ev.Kind.(type) {
		case *sessionv1.SessionEvent_TurnStarted:
			curTurnNum = k.TurnStarted.GetTurn()
			if !evAt.IsZero() {
				lastTurnStart = evAt
			}
		case *sessionv1.SessionEvent_UserMessage:
			if !evAt.IsZero() {
				lastTurnStart = evAt
			}
		case *sessionv1.SessionEvent_CacheWarmup:
			cw := k.CacheWarmup
			if cw == nil {
				continue
			}
			if cw.Error == "" {
				warmupCount++
				if !evAt.IsZero() && evAt.After(lastReqAt) {
					lastReqAt = evAt
				}
			}
			if u := cw.Usage; u != nil {
				warmupIn += u.InputTokens
				warmupOut += u.OutputTokens
				if u.CostUsd > 0 {
					warmupCostUsd += u.CostUsd
				} else {
					cwCached := u.CacheReadTokens + u.CacheWriteTokens
					cwUncached := uint64(0)
					cwRead := u.CacheReadTokens
					if cwRead == 0 && cw.Hit && u.InputTokens > u.CacheWriteTokens {
						cwRead = u.InputTokens - u.CacheWriteTokens
						cwCached = cwRead + u.CacheWriteTokens
					}
					if u.InputTokens > cwCached {
						cwUncached = u.InputTokens - cwCached
					}
					if usd, ok := EstimateReferenceCost(effectiveModel, cwUncached, cwRead, u.CacheWriteTokens, u.OutputTokens); ok {
						warmupCostUsd += usd
					}
				}
			}

		case *sessionv1.SessionEvent_TurnCompleted:
			tc := k.TurnCompleted
			if tc == nil || tc.Usage == nil {
				continue
			}
			u := tc.Usage
			turnNum := tc.Turn
			if turnNum == 0 {
				curTurnNum++
				turnNum = curTurnNum
			}
			// In Aide ACP sessions (internal/provider/acp), Usage.InputTokens is
			// total prompt tokens (uncached + cacheRead + cacheWrite).
			cachedTotal := u.CacheReadTokens + u.CacheWriteTokens
			uncachedIn := uint64(0)
			if u.InputTokens > cachedTotal {
				uncachedIn = u.InputTokens - cachedTotal
			}
			ctxTok := u.ContextTokens
			if ctxTok == 0 {
				ctxTok = uncachedIn + cachedTotal
			}

			ts := &sessionv1.AntigravityTurnStat{
				Turn:                turnNum,
				StepIndex:           uint32(ev.Seq),
				Model:               effectiveModel,
				UncachedInputTokens: uncachedIn,
				CacheReadTokens:     u.CacheReadTokens,
				CacheWriteTokens:    u.CacheWriteTokens,
				OutputTokens:        u.OutputTokens,
				ThinkingTokens:      u.ThinkingTokens,
				ContextTokens:       ctxTok,
				TtftMs:              u.TtftMs,
				StreamingMs:         u.StreamingMs,
			}
			totIn := uncachedIn + cachedTotal
			if totIn > 0 {
				ts.CacheHitPercent = round1(float64(u.CacheReadTokens) * 100.0 / float64(totIn))
			}

			if ctxTok > 0 {
				mKey := normalizeModelPricingKey(effectiveModel)
				if prev := prevCtxByModel[mKey]; prev > 0 &&
					float64(ctxTok) < float64(prev)*compactionKeepRatioCeiling &&
					prev > ctxTok && prev-ctxTok > compactionMinDropTokens {
					implicitComp++
				}
				prevCtxByModel[mKey] = ctxTok
			}

			if u.CostUsd > 0 {
				ts.CostUsd = u.CostUsd
			} else if usd, ok := EstimateReferenceCost(effectiveModel, uncachedIn, u.CacheReadTokens, u.CacheWriteTokens, u.OutputTokens); ok {
				ts.CostUsd = usd
			}

			var explicitDur uint64
			if !lastTurnStart.IsZero() && !evAt.IsZero() && evAt.After(lastTurnStart) {
				explicitDur = uint64(evAt.Sub(lastTurnStart).Milliseconds())
			}
			hasTtft := u.TtftMs > 0
			hasStream := u.StreamingMs > 0
			if hasTtft && u.OutputTokens > 0 {
				ttftSum += u.TtftMs
				ttftCount++
			}
			sp := computeSpeedSample(u.OutputTokens, u.TtftMs, u.StreamingMs, explicitDur, hasTtft, hasStream)
			if sp.outputTokens > 0 && sp.tpsDurationMs > 0 {
				ts.TokensPerSecond = sp.tps
				samples = append(samples, sp)
				totalOut += sp.outputTokens
				totalDur += sp.tpsDurationMs
			}

			reqTime := lastTurnStart
			if reqTime.IsZero() {
				reqTime = evAt
			}
			if !reqTime.IsZero() {
				ts.Timestamp = timestamppb.New(reqTime)
			}
			if !evAt.IsZero() && evAt.After(lastReqAt) {
				lastReqAt = evAt
			} else if !reqTime.IsZero() && reqTime.After(lastReqAt) {
				lastReqAt = reqTime
			}
			acpTurns = append(acpTurns, ts)
			lastTurnStart = time.Time{}
		}
	}

	// If local archive exists and ACP events have no TurnCompleted usage yet, return archive stats with warmup overlay.
	if archiveStats != nil && len(acpTurns) == 0 {
		out := archiveStats
		out.SessionId = sessionID
		out.WarmupCount = warmupCount
		out.WarmupInputTokens = warmupIn
		out.WarmupOutputTokens = warmupOut
		out.ReferenceCostUsd += warmupCostUsd
		if out.Model == "" {
			out.Model = effectiveModel
		}
		if lastReqAt.After(out.CacheStatus.GetLastRequestAt().AsTime()) {
			out.CacheStatus = buildCacheStatus(
				out.ContextUsedTokens,
				lastReqAt,
				warmupCount, warmupIn, warmupOut,
				autoWarmup,
				out.CacheStatus.GetLastDropCause(),
				out.CacheStatus.GetLastDropWastedTokens(),
				"",
				now,
			)
		} else if out.CacheStatus != nil {
			out.CacheStatus.WarmupCount = warmupCount
			out.CacheStatus.WarmupInputTokens = warmupIn
			out.CacheStatus.WarmupOutputTokens = warmupOut
			out.CacheStatus.AutoWarmup = autoWarmup
		}
		return out
	}

	source := "acp"
	if archiveStats != nil {
		source = "merged"
	}
	stats := &sessionv1.AntigravitySessionStats{
		SessionId:          sessionID,
		Source:             source,
		Model:              effectiveModel,
		Turns:              acpTurns,
		WarmupCount:        warmupCount,
		WarmupInputTokens:  warmupIn,
		WarmupOutputTokens: warmupOut,
	}

	for _, ts := range acpTurns {
		stats.UncachedInputTokens += ts.UncachedInputTokens
		stats.CacheReadTokens += ts.CacheReadTokens
		stats.CacheWriteTokens += ts.CacheWriteTokens
		stats.OutputTokens += ts.OutputTokens
		stats.ThinkingTokens += ts.ThinkingTokens
		stats.ReferenceCostUsd += ts.CostUsd
	}
	stats.ReferenceCostUsd += warmupCostUsd

	totIn := stats.UncachedInputTokens + stats.CacheReadTokens + stats.CacheWriteTokens
	if totIn > 0 {
		stats.CacheHitPercent = round1(float64(stats.CacheReadTokens) * 100.0 / float64(totIn))
	}
	if len(acpTurns) > 0 {
		stats.ContextUsedTokens = acpTurns[len(acpTurns)-1].ContextTokens
	}
	if archiveStats != nil {
		if len(archiveStats.ContextCategories) > 0 {
			stats.ContextCategories = archiveStats.ContextCategories
		}
		if archiveStats.ContextMaxTokens > 0 {
			stats.ContextMaxTokens = archiveStats.ContextMaxTokens
		}
		if len(archiveStats.Compactions) > 0 {
			stats.Compactions = archiveStats.Compactions
		}
	}
	if stats.ContextMaxTokens == 0 && effectiveModel != "" && stats.ContextUsedTokens > 0 {
		stats.ContextMaxTokens = EstimateModelContextWindow(effectiveModel)
	}
	stats.CompactionCount = max(uint32(len(stats.Compactions)), implicitComp)

	if ttftCount > 0 {
		stats.AvgTtftMs = uint64(math.Round(float64(ttftSum) / float64(ttftCount)))
	} else if archiveStats != nil && archiveStats.AvgTtftMs > 0 {
		stats.AvgTtftMs = archiveStats.AvgTtftMs
	}
	if totalDur > 0 && totalOut > 0 {
		stats.TokensPerSecond = round1(float64(totalOut) * 1000.0 / float64(totalDur))
	} else if archiveStats != nil && archiveStats.TokensPerSecond > 0 {
		stats.TokensPerSecond = archiveStats.TokensPerSecond
	}
	if peak := robustPeakTps(samples); peak > 0 {
		stats.PeakTokensPerSecond = peak
	} else if archiveStats != nil && archiveStats.PeakTokensPerSecond > 0 {
		stats.PeakTokensPerSecond = archiveStats.PeakTokensPerSecond
	}

	compStepMap := map[uint32]bool{}
	for _, cp := range stats.Compactions {
		compStepMap[cp.StepIndex] = true
	}
	anomCount, lastCause, lastWasted := annotateTurnCacheAnomalies(stats.Turns, compStepMap)
	stats.CacheAnomalyCount = anomCount

	stats.CacheStatus = buildCacheStatus(
		stats.ContextUsedTokens,
		lastReqAt,
		warmupCount,
		warmupIn,
		warmupOut,
		autoWarmup,
		lastCause,
		lastWasted,
		"",
		now,
	)
	return stats
}

func round1(v float64) float64 {
	return math.Round(v*10.0) / 10.0
}
