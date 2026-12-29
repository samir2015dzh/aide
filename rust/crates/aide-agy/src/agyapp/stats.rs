//! A conversation's stats (`stats.go`): context use and its categories,
//! token totals, speed, reference cost, compactions and the cache's state;
//! from the app's archive, or from an Aide session's events.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::SystemTime;

use aide_proto::aide::session::v1 as sv1;
use regex::Regex;
use sv1::__buffa::oneof::session_event::Kind;

use super::db::{CompactionRecord, GenRecord, RawCategoryGroup};
use super::transcript::TrParsed;
use super::{
    Conv, NoSession, Time, as_time, go_lower, is_id, read_detailed, read_folders_at, sub_millis, system_time, ts_field,
    ts_of,
};
use buffa::MessageField;

const DEFAULT_CACHE_TTL_SEC: i64 = 300;
const MIN_CACHEABLE_CONTEXT_TOKENS: u64 = 4000;
const SHORT_INTERVAL_MAX_GAP_MS: i64 = 180_000;
const COMPACTION_KEEP_RATIO_CEILING: f64 = 0.72; // >28% drop
const COMPACTION_MIN_DROP_TOKENS: u64 = 30_000;

#[derive(Clone, Copy)]
struct Rate {
    input: f64,
    cache_read: f64,
    cache_write: f64,
    output: f64,
}

static PARENS_STRIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^)]*\)").unwrap());
static CLAUDE_VER_DOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(claude-(?:opus|sonnet|haiku)-[0-9]+)\.([0-9]+)").unwrap());
static CLAUDE_MATCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)claude[\t\n\x0C\r -]*(opus|sonnet|haiku)[\t\n\x0C\r -]*([0-9]+)[.-]([0-9]+)").unwrap()
});
static GEMINI_FLASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)gemini[\t\n\x0C\r -]*([0-9]+(?:\.[0-9]+)?)[\t\n\x0C\r -]*flash").unwrap());
static EFFORT_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-(?:low|medium|high|xhigh|extra-high|max|minimal|thinking)$").unwrap());

/// What's after the last "::" and then the last "/".
fn model_id(model: &str) -> &str {
    let mut id = model;
    if let Some(i) = id.rfind("::") {
        id = &id[i + 2..];
    }
    if let Some(i) = id.rfind('/') {
        id = &id[i + 1..];
    }
    id
}

/// `strings.Join(strings.Fields(s), "-")`.
fn dashed(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join("-")
}

/// The context window, in tokens, of a model (agy-powertools'
/// lib/model-context.mjs).
pub fn estimate_model_context_window(model: &str) -> u64 {
    let id = model_id(model.trim());
    let lower_raw = go_lower(id);
    let norm = go_lower(&dashed(PARENS_STRIP.replace_all(id, "").trim()));
    if norm.starts_with("orchestrator") || lower_raw.contains("orchestrator") {
        return if lower_raw.contains("claude") { 200_000 } else { 1_000_000 };
    }
    if has_model_prefix(&norm, &["gemini", "gpt-6", "gpt-5.4", "gpt-4.1"]) {
        1_000_000
    } else if has_model_prefix(&norm, &["gpt-5"]) {
        400_000
    } else if has_model_prefix(&norm, &["claude", "o3", "o4", "glm-5", "qwen3", "kimi"]) {
        200_000
    } else if has_model_prefix(&norm, &["deepseek", "gpt-4o", "glm", "qwen", "minimax"]) {
        128_000
    } else {
        200_000
    }
}

fn has_model_prefix(norm: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|&p| {
        if norm == p {
            return true;
        }
        if let Some(rest) = norm.strip_prefix(p) {
            let next = rest.as_bytes()[0];
            if matches!(next, b'-' | b'_' | b'.' | b':') {
                return true;
            }
            // gemini4, qwen2: a digit right after the family's name.
            if matches!(p, "gemini" | "claude" | "deepseek" | "qwen") && next.is_ascii_digit() {
                return true;
            }
        }
        false
    })
}

/// `normalizeModelPricingKey`.
fn normalize_model_pricing_key(raw_model: &str) -> String {
    let raw = raw_model.trim();
    if raw.is_empty() {
        return String::new();
    }
    let raw = model_id(raw);
    let lower_raw = go_lower(raw);
    if lower_raw.contains("orchestrator") {
        if let Some(m) = CLAUDE_MATCH.captures(raw) {
            return format!("claude-{}-{}-{}", go_lower(&m[1]), &m[2], &m[3]);
        }
        if let Some(m) = GEMINI_FLASH.captures(raw) {
            return format!("gemini-{}-flash", &m[1]);
        }
        return if lower_raw.contains("hydrogen") {
            "gemini-4-hydrogen"
        } else if lower_raw.contains("neon") {
            "gemini-4-neon"
        } else if lower_raw.contains("argon") {
            "gemini-4-argon"
        } else {
            "gemini-4-carbon"
        }
        .into();
    }
    let cleaned = dashed(&go_lower(PARENS_STRIP.replace_all(raw, "").trim()));
    let cleaned = CLAUDE_VER_DOT.replace_all(&cleaned, "$1-$2");
    EFFORT_SUFFIX.replace_all(&cleaned, "").into_owned()
}

fn lookup_pricing_rate(model: &str) -> Option<Rate> {
    let key = normalize_model_pricing_key(model);
    if key.is_empty() {
        return None;
    }
    let r = |input, cache_read, cache_write, output| Rate { input, cache_read, cache_write, output };
    let table = [
        ("gemini-4-carbon", r(4.0, 0.2, 4.0, 20.0)),
        ("gemini-4-argon", r(4.0, 0.2, 4.0, 20.0)),
        ("gemini-4-neon", r(3.0, 0.15, 3.0, 15.0)),
        ("gemini-4-hydrogen", r(1.5, 0.075, 1.5, 7.5)),
        ("claude-opus-5-5", r(4.0, 0.2, 5.0, 20.0)),
        ("claude-sonnet-5-5", r(2.0, 0.1, 2.5, 10.0)),
        ("claude-haiku-5-5", r(0.10, 0.01, 0.125, 0.50)),
        ("claude-opus-4-6", r(5.0, 0.5, 6.25, 25.0)),
        ("claude-opus-4-5", r(5.0, 0.5, 6.25, 25.0)),
        ("claude-sonnet-4", r(3.0, 0.3, 3.75, 15.0)),
    ];
    for (prefix, rate) in table {
        if key == prefix || key.starts_with(&format!("{prefix}-")) || key.starts_with(&format!("{prefix}.")) {
            return Some(rate);
        }
    }
    if key.starts_with("gemini-") && key.contains("flash") {
        return Some(r(0.30, 0.03, 0.30, 2.50));
    }
    if key.starts_with("gemini-3") || key.starts_with("gemini-2.5-pro") {
        return Some(r(2.0, 0.2, 2.0, 12.0));
    }
    None
}

/// The standard API reference cost in USD of token counts (agy-powertools'
/// lib/pricing.mjs rates, cache reads and writes included); None when the
/// model has no known rate.
pub fn estimate_reference_cost(
    model: &str,
    uncached_in: u64,
    cache_read: u64,
    cache_write: u64,
    out: u64,
) -> Option<f64> {
    let rate = lookup_pricing_rate(model)?;
    Some(
        (uncached_in as f64 * rate.input
            + cache_read as f64 * rate.cache_read
            + cache_write as f64 * rate.cache_write
            + out as f64 * rate.output)
            / 1e6,
    )
}

/// The detailed stats of one conversation in folder.
pub fn read_stats(folder: &str, id: &str, now: SystemTime) -> Result<sv1::AntigravitySessionStats, NoSession> {
    read_detailed(folder, id, now).map(|(_, _, st)| st)
}

/// `speedSample`: one LLM request's decode, for speed and its IQR.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SpeedSample {
    pub output_tokens: u64,
    pub streaming_ms: u64,
    pub has_streaming: bool,
    pub tps_duration_ms: u64,
    pub tps: f64,
    pub whole_tps: f64,
    pub is_streamed: bool,
}

fn is_buffered_tail_flush(output_tokens: u64, streaming_ms: u64, duration_ms: u64, has_streaming: bool) -> bool {
    duration_ms > 0
        && has_streaming
        && streaming_ms < 1500
        && (streaming_ms as f64) / (duration_ms as f64) < 0.06
        && output_tokens >= 500
}

pub(crate) fn compute_speed_sample(
    output_tokens: u64,
    ttft_ms: u64,
    streaming_ms: u64,
    explicit_dur_ms: u64,
    has_ttft: bool,
    has_streaming: bool,
) -> SpeedSample {
    let mut dur = explicit_dur_ms;
    if dur == 0 && has_ttft && has_streaming {
        dur = ttft_ms.wrapping_add(streaming_ms);
    }
    let buffered = is_buffered_tail_flush(output_tokens, streaming_ms, dur, has_streaming);
    let is_streamed = has_streaming && streaming_ms >= 500 && output_tokens >= 20 && !buffered;
    let tps_dur = if is_streamed { streaming_ms } else { dur };
    let rate = |d: u64| if output_tokens > 0 && d > 0 { round1(output_tokens as f64 * 1000.0 / d as f64) } else { 0.0 };
    SpeedSample {
        output_tokens,
        streaming_ms,
        has_streaming,
        tps_duration_ms: tps_dur,
        tps: rate(tps_dur),
        whole_tps: rate(dur),
        is_streamed,
    }
}

/// `robustPeakTps`: the fastest sustained decode, outliers (Tukey's
/// fences) left out.
pub(crate) fn robust_peak_tps(samples: &[SpeedSample]) -> f64 {
    let valid: Vec<&SpeedSample> =
        samples.iter().filter(|s| s.output_tokens > 0 && s.tps > 0.0 && s.tps.is_finite()).collect();
    if valid.is_empty() {
        return 0.0;
    }
    let sustained: Vec<&SpeedSample> = valid
        .iter()
        .copied()
        .filter(|s| s.has_streaming && s.streaming_ms >= 3000 && s.output_tokens >= 100 && s.is_streamed)
        .collect();
    let pool = if sustained.is_empty() { valid } else { sustained };
    let max_of = |l: &[&SpeedSample]| l.iter().fold(0.0f64, |p, s| if s.tps > p { s.tps } else { p });
    if pool.len() < 5 {
        return max_of(&pool);
    }
    let mut sorted: Vec<f64> = pool.iter().map(|s| s.tps).collect();
    sorted.sort_by(f64::total_cmp);
    let quantile = |p: f64| {
        let pos = (sorted.len() - 1) as f64 * p;
        let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
        if lo == hi { sorted[lo] } else { sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64) }
    };
    let (q1, q3) = (quantile(0.25), quantile(0.75));
    let fence = (q3 + 1.5 * (q3 - q1)).max(q3 * 1.25);
    let accepted: Vec<&SpeedSample> =
        pool.iter().copied().filter(|s| s.tps <= fence || (s.whole_tps > 0.0 && s.whole_tps >= s.tps * 0.5)).collect();
    if accepted.is_empty() { sorted[sorted.len() - 1] } else { max_of(&accepted) }
}

/// Largest-remainder (Hamilton) apportionment of used tokens over the
/// categories, summing to used exactly; Skills taken out of System Prompt.
fn apportion_context_categories(used: u64, raw: &[RawCategoryGroup]) -> Vec<sv1::ContextCategoryStat> {
    if used == 0 || raw.is_empty() {
        return Vec::new();
    }
    let mut expanded: Vec<RawCategoryGroup> = Vec::new();
    for g in raw {
        if g.label == "System Prompt" {
            let skills = g
                .children
                .iter()
                .find(|c| crate::agytools::gojson::field_name_matches(&c.label, "skills") && c.tokens > 0)
                .map_or(0, |c| c.tokens);
            if skills > 0 {
                let rem = g.tokens.saturating_sub(skills);
                if rem > 0 {
                    expanded.push(RawCategoryGroup {
                        key: g.key.clone(),
                        label: g.label.clone(),
                        tokens: rem,
                        children: vec![],
                    });
                }
                expanded.push(RawCategoryGroup {
                    key: "skills".into(),
                    label: "Skills".into(),
                    tokens: skills,
                    children: vec![],
                });
                continue;
            }
        }
        if g.tokens > 0 {
            expanded.push(g.clone());
        }
    }
    if expanded.is_empty() {
        return Vec::new();
    }
    let total: u64 = expanded.iter().fold(0u64, |a, g| a.wrapping_add(g.tokens));
    if total == 0 {
        return Vec::new();
    }
    let mut counts = vec![0u64; expanded.len()];
    let mut rems: Vec<(usize, f64)> = Vec::with_capacity(expanded.len());
    let mut floor_sum: u64 = 0;
    for (i, g) in expanded.iter().enumerate() {
        let exact = used as f64 * g.tokens as f64 / total as f64;
        let fl = exact.floor() as u64;
        counts[i] = fl;
        floor_sum = floor_sum.wrapping_add(fl);
        rems.push((i, exact - fl as f64));
    }
    rems.sort_by(|a, b| {
        if a.1 != b.1 {
            if b.1 > a.1 { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less }
        } else {
            a.0.cmp(&b.0)
        }
    });
    if used > floor_sum {
        for i in 0..used - floor_sum {
            counts[rems[(i as usize) % rems.len()].0] += 1;
        }
    }
    expanded
        .iter()
        .zip(counts)
        .map(|(g, n)| sv1::ContextCategoryStat {
            key: if g.key.is_empty() { go_lower(&g.label.replace(' ', "_")) } else { g.key.clone() },
            label: g.label.clone(),
            tokens: n,
            estimated: true,
            ..Default::default()
        })
        .collect()
}

/// Whether a context of prev then cur tokens was compacted between.
fn compacted(prev: u64, cur: u64) -> bool {
    prev > 0
        && (cur as f64) < prev as f64 * COMPACTION_KEEP_RATIO_CEILING
        && prev > cur
        && prev - cur > COMPACTION_MIN_DROP_TOKENS
}

/// `annotateTurnCacheAnomalies`: flags the cache "cleared", "dropped" or
/// "missed" between turns at most 180 s apart, by model, starting over at
/// a compaction. The count, and the last one's cause and wasted tokens.
pub(crate) fn annotate_turn_cache_anomalies(
    turns: &mut [sv1::AntigravityTurnStat],
    compaction_steps: &std::collections::HashSet<u32>,
) -> (u32, String, u64) {
    let (mut count, mut last_cause, mut last_wasted) = (0u32, String::new(), 0u64);
    if turns.is_empty() {
        return (count, last_cause, last_wasted);
    }
    let cached_models: std::collections::HashSet<String> =
        turns.iter().filter(|t| t.cache_read_tokens > 0).map(|t| normalize_model_pricing_key(&t.model)).collect();
    #[derive(Clone, Copy)]
    struct Prev {
        ts_ms: i64,
        cache: u64,
        hit: f64,
        total_in: u64,
        anomalous: bool,
    }
    let mut last_by_model: HashMap<String, Prev> = HashMap::new();
    let mut prev_ctx: HashMap<String, u64> = HashMap::new();
    for t in turns.iter_mut() {
        let mut m_key = normalize_model_pricing_key(&t.model);
        if m_key.is_empty() {
            m_key = "__default__".into();
        }
        let mut cur_total_in =
            t.uncached_input_tokens.wrapping_add(t.cache_read_tokens).wrapping_add(t.cache_write_tokens);
        if t.context_tokens > cur_total_in {
            cur_total_in = t.context_tokens;
        }
        // A compaction at or before this turn starts the baseline over.
        if compacted(prev_ctx.get(&m_key).copied().unwrap_or(0), cur_total_in) {
            last_by_model.remove(&m_key);
        }
        if compaction_steps.contains(&t.step_index) {
            last_by_model.remove(&m_key);
        }
        if cur_total_in > 0 {
            prev_ctx.insert(m_key.clone(), cur_total_in);
        }

        let at = t.timestamp.as_option().map(|_| as_time(&t.timestamp));
        let ts_ms = at.filter(|a| a.div_euclid(1_000_000_000) > 0).map(|a| a.div_euclid(1_000_000) as i64);

        let mut anomalous = false;
        if let (Some(prev), Some(ts_ms)) = (last_by_model.get(&m_key).copied(), ts_ms)
            && cur_total_in >= 4000
            && cur_total_in as f64 >= prev.total_in as f64 * 0.6
        {
            let diff = ts_ms - prev.ts_ms;
            if (0..=SHORT_INTERVAL_MAX_GAP_MS).contains(&diff) {
                t.gap_ms = diff as u64;
                let cur_hit = t.cache_hit_percent;
                if prev.cache >= 4000 && prev.hit >= 50.0 {
                    if t.cache_read_tokens == 0 {
                        t.cache_anomaly = "cleared".into();
                        anomalous = true;
                        last_wasted = prev.cache;
                    } else if prev.hit - cur_hit >= 40.0
                        && cur_hit < 20.0
                        && (t.cache_read_tokens as f64) < prev.cache as f64 * 0.5
                    {
                        t.cache_anomaly = "dropped".into();
                        anomalous = true;
                        last_wasted = prev.cache - t.cache_read_tokens;
                    }
                } else if t.cache_read_tokens == 0
                    && cached_models.contains(&m_key)
                    && (prev.anomalous || prev.total_in >= 16000)
                {
                    t.cache_anomaly = "missed".into();
                    anomalous = true;
                    last_wasted = t.uncached_input_tokens;
                }
                if anomalous {
                    count += 1;
                    last_cause = t.cache_anomaly.clone();
                }
            } else if diff > 0 {
                t.gap_ms = diff as u64;
            }
        }
        if cur_total_in >= 2000
            && let Some(ts_ms) = ts_ms
        {
            last_by_model.insert(
                m_key,
                Prev { ts_ms, cache: t.cache_read_tokens, hit: t.cache_hit_percent, total_in: cur_total_in, anomalous },
            );
        }
    }
    (count, last_cause, last_wasted)
}

/// What `buildCacheStatus` is given.
#[derive(Default)]
pub(crate) struct CacheArgs<'a> {
    pub context_tokens: u64,
    pub last_req_at: Time,
    pub warmup_count: u32,
    pub warmup_in: u64,
    pub warmup_out: u64,
    pub auto_warmup: bool,
    pub last_drop_cause: &'a str,
    pub last_drop_wasted: u64,
    pub unavailable_reason: &'a str,
}

pub(crate) fn build_cache_status(a: CacheArgs<'_>, now: i128) -> sv1::SessionCacheStatus {
    let mut cs = sv1::SessionCacheStatus {
        ttl_seconds: DEFAULT_CACHE_TTL_SEC as u32,
        context_tokens: a.context_tokens,
        warmup_count: a.warmup_count,
        warmup_input_tokens: a.warmup_in,
        warmup_output_tokens: a.warmup_out,
        auto_warmup: a.auto_warmup,
        last_drop_cause: a.last_drop_cause.into(),
        last_drop_wasted_tokens: a.last_drop_wasted,
        last_request_at: ts_field(a.last_req_at),
        ..Default::default()
    };
    if a.context_tokens == 0 && a.last_req_at.is_none() {
        cs.warmth = "unknown".into();
        cs.unavailable_reason = if a.unavailable_reason.is_empty() {
            "no token usage or request timestamp recorded yet".into()
        } else {
            a.unavailable_reason.into()
        };
        return cs;
    }
    if a.context_tokens > 0 && a.context_tokens < MIN_CACHEABLE_CONTEXT_TOKENS {
        cs.warmth = "under_threshold".into();
        return cs;
    }
    let Some(last) = a.last_req_at else {
        cs.warmth = "unknown".into();
        cs.unavailable_reason = "request timestamp unavailable in archive".into();
        return cs;
    };
    cs.expires_at = MessageField::some(ts_of(last + i128::from(DEFAULT_CACHE_TTL_SEC) * 1_000_000_000));
    let d = (now - last).clamp(i128::from(i64::MIN), i128::from(i64::MAX));
    let idle = (d as f64 / 1e9).max(0.0);
    cs.warmth = if idle < 60.0 {
        "hot"
    } else if idle < DEFAULT_CACHE_TTL_SEC as f64 {
        "warm"
    } else {
        "cold"
    }
    .into();
    cs
}

/// `buildArchiveStats`.
pub(crate) fn build_archive_stats(c: &Conv, now: i128) -> sv1::AntigravitySessionStats {
    let src = match c.source.as_str() {
        "db" => "archive_db",
        "transcript" => "archive_transcript",
        _ => "",
    };
    let mut stats = sv1::AntigravitySessionStats {
        session_id: c.id.clone(),
        source: src.into(),
        model: c.model.clone(),
        ..Default::default()
    };
    if c.source.is_empty() {
        stats.cache_status =
            MessageField::some(build_cache_status(CacheArgs { unavailable_reason: &c.err, ..Default::default() }, now));
        return stats;
    }

    let mut compaction_steps = std::collections::HashSet::new();
    let mut latest_active: Option<&CompactionRecord> = None;
    if let Some(d) = &c.db {
        for cp in &d.compactions {
            stats.compactions.push(sv1::CompactionCheckpointStat {
                step_index: cp.step_idx.max(0) as u32,
                active: cp.active,
                summary_tokens_est: cp.summary_tokens,
                timestamp: ts_field(cp.at),
                ..Default::default()
            });
            compaction_steps.insert(cp.step_idx.max(0) as u32);
            if cp.active {
                latest_active = Some(cp);
            }
        }
    }

    let has_db_generations = c.db.as_ref().is_some_and(|d| {
        d.generations.iter().any(|g| {
            g.input_tokens + g.cache_read_tokens + g.cache_write_tokens + g.output_tokens + g.thinking_tokens > 0
                || g.context.is_some()
                || g.has_ttft
                || g.has_streaming
        })
    });
    let mut t = DbTurns::default();
    let mut last_req_at: Time = None;
    let mut implicit_comp = 0u32;

    if has_db_generations && let Some(d) = &c.db {
        t = build_turns_from_db_generations(c);
        stats.turns = std::mem::take(&mut t.turns);
        last_req_at = t.last_req_at;
        implicit_comp = t.implicit_compactions;

        // The latest generation's context, and its categories apportioned.
        let gens = &d.generations;
        let latest = gens
            .iter()
            .rev()
            .find(|g| g.input_tokens + g.cache_read_tokens > 0 || (g.context.is_some() && !g.step_indices.is_empty()))
            .or_else(|| gens.iter().rev().find(|g| g.context.is_some()));
        if let Some(lg) = latest {
            if !lg.model_name.is_empty() {
                stats.model = lg.model_name.clone();
            }
            let mut used = lg.input_tokens + lg.cache_read_tokens + lg.cache_write_tokens;
            if used == 0
                && let Some(cx) = &lg.context
            {
                used = cx.used_tokens;
            }
            let raw_max = lg.context.as_ref().map_or(0, |cx| cx.max_tokens);
            let mut raw_cats: Vec<RawCategoryGroup> =
                lg.context.as_ref().map_or_else(Vec::new, |cx| cx.categories.clone());

            // A checkpoint after the latest generation: the context as compacted.
            let gen_max_step = lg.step_indices.iter().copied().fold(-1i64, i64::max);
            if let Some(cp) = latest_active
                && gen_max_step >= 0
                && cp.step_idx > gen_max_step
                && used > 0
            {
                let summary_est = if cp.summary_tokens == 0 {
                    ((used as f64 * 0.12).round() as u64).min(12000)
                } else {
                    cp.summary_tokens
                };
                let non_msg: Vec<RawCategoryGroup> = raw_cats
                    .iter()
                    .filter(|g| {
                        let l = go_lower(g.label.trim());
                        l != "messages" && l != "chat messages"
                    })
                    .cloned()
                    .collect();
                let mut fixed: u64 = non_msg.iter().map(|g| g.tokens).sum();
                if non_msg.is_empty() {
                    fixed = ((used as f64 * 0.12).round() as u64).min(18000);
                }
                if fixed + summary_est < used {
                    used = fixed + summary_est;
                    raw_cats = if non_msg.is_empty() {
                        Vec::new()
                    } else {
                        let mut v = non_msg;
                        v.push(RawCategoryGroup {
                            key: "messages-compacted".into(),
                            label: "Chat Messages".into(),
                            tokens: summary_est,
                            children: vec![],
                        });
                        v
                    };
                }
            }

            stats.context_used_tokens = used;
            if raw_max > 0 && used <= raw_max {
                stats.context_max_tokens = raw_max;
            } else if !stats.model.is_empty() {
                stats.context_max_tokens = estimate_model_context_window(&stats.model);
            }
            stats.context_categories = apportion_context_categories(used, &raw_cats);
        }

        // Checkpoints' own requests count in the totals (as session-parser.mjs).
        for cpu in &d.checkpoint_usages {
            stats.uncached_input_tokens += cpu.input_tokens;
            stats.cache_read_tokens += cpu.cache_read_tokens;
            stats.output_tokens += cpu.output_tokens;
            stats.thinking_tokens += cpu.thinking_tokens;
            if let Some(usd) =
                estimate_reference_cost(&cpu.model_name, cpu.input_tokens, cpu.cache_read_tokens, 0, cpu.output_tokens)
            {
                stats.reference_cost_usd += usd;
            }
        }
    } else if let Some(tr) = &c.tr
        && !tr.turns.is_empty()
    {
        let (turns, lra, ic) = build_turns_from_transcript(tr);
        stats.turns = turns;
        last_req_at = lra;
        implicit_comp = ic;
        if stats.model.is_empty() && !tr.model.is_empty() {
            stats.model = tr.model.clone();
        }
        if let Some(last) = stats.turns.last() {
            stats.context_used_tokens = last.context_tokens;
            if !stats.model.is_empty() {
                stats.context_max_tokens = estimate_model_context_window(&stats.model);
            }
        }
    }

    for ts in &stats.turns {
        stats.uncached_input_tokens += ts.uncached_input_tokens;
        stats.cache_read_tokens += ts.cache_read_tokens;
        stats.cache_write_tokens += ts.cache_write_tokens;
        stats.output_tokens += ts.output_tokens;
        stats.thinking_tokens += ts.thinking_tokens;
        stats.reference_cost_usd += ts.cost_usd;
    }
    let total_in = stats.uncached_input_tokens + stats.cache_read_tokens + stats.cache_write_tokens;
    if total_in > 0 {
        stats.cache_hit_percent = round1(stats.cache_read_tokens as f64 * 100.0 / total_in as f64);
    }
    if stats.context_max_tokens == 0 && !stats.model.is_empty() && stats.context_used_tokens > 0 {
        stats.context_max_tokens = estimate_model_context_window(&stats.model);
    }
    stats.compaction_count = (stats.compactions.len() as u32).max(implicit_comp);
    if t.ttft_count > 0 {
        stats.avg_ttft_ms = (t.ttft_sum as f64 / t.ttft_count as f64).round() as u64;
    }
    if t.total_dur > 0 && t.total_out > 0 {
        stats.tokens_per_second = round1(t.total_out as f64 * 1000.0 / t.total_dur as f64);
    }
    stats.peak_tokens_per_second = robust_peak_tps(&t.samples);

    let (anom, last_cause, last_wasted) = annotate_turn_cache_anomalies(&mut stats.turns, &compaction_steps);
    stats.cache_anomaly_count = anom;

    if last_req_at.is_none() {
        last_req_at = c.items.iter().rev().find_map(|it| it.at);
    }
    stats.cache_status = MessageField::some(build_cache_status(
        CacheArgs {
            context_tokens: stats.context_used_tokens,
            last_req_at,
            last_drop_cause: &last_cause,
            last_drop_wasted: last_wasted,
            ..Default::default()
        },
        now,
    ));
    stats
}

/// What `buildTurnsFromDBGenerations` returns.
#[derive(Default)]
struct DbTurns {
    turns: Vec<sv1::AntigravityTurnStat>,
    samples: Vec<SpeedSample>,
    ttft_sum: u64,
    ttft_count: u64,
    total_out: u64,
    total_dur: u64,
    last_req_at: Time,
    implicit_compactions: u32,
}

fn build_turns_from_db_generations(c: &Conv) -> DbTurns {
    struct Bound<'a> {
        turn_num: u32,
        step_start: i64,
        step_end: i64,
        at: Time,
        gens: Vec<&'a GenRecord>,
    }
    let d = c.db.as_ref().expect("db");
    let mut bounds: Vec<Bound<'_>> = Vec::new();
    if let Some(tr) = c.tr.as_ref().filter(|tr| !tr.turns.is_empty()) {
        for t in &tr.turns {
            bounds.push(Bound {
                turn_num: t.turn_num as u32,
                step_start: t.step_start,
                step_end: t.step_end,
                at: t.started_at,
                gens: vec![],
            });
        }
    } else {
        let users: Vec<_> = d.items.iter().filter(|it| it.kind == super::ItemKind::User).collect();
        for (i, u) in users.iter().enumerate() {
            let mut end = i64::from(i32::MAX);
            if i + 1 < users.len() && users[i + 1].step_idx > u.step_idx {
                end = users[i + 1].step_idx - 1;
            }
            bounds.push(Bound {
                turn_num: i as u32 + 1,
                step_start: u.step_idx,
                step_end: end,
                at: u.at,
                gens: vec![],
            });
        }
    }

    if bounds.is_empty() {
        for (i, g) in d.generations.iter().enumerate() {
            bounds.push(Bound { turn_num: i as u32 + 1, step_start: g.idx, step_end: g.idx, at: None, gens: vec![g] });
        }
    } else {
        // Each generation goes to the turn its steps are in, else in order.
        let mut unassigned = 0;
        let n = bounds.len();
        for g in &d.generations {
            let mut owner: Option<usize> = None;
            for &si in &g.step_indices {
                for (bi, b) in bounds.iter().enumerate() {
                    if si >= b.step_start && (si <= b.step_end || bi == n - 1) && owner.is_none_or(|o| bi < o) {
                        owner = Some(bi);
                    }
                }
            }
            let owner = owner.unwrap_or_else(|| {
                if g.step_indices.is_empty() && unassigned < n {
                    unassigned += 1;
                    unassigned - 1
                } else {
                    n - 1
                }
            });
            bounds[owner].gens.push(g);
        }
    }

    let mut out = DbTurns::default();
    let mut prev_used: HashMap<String, u64> = HashMap::new();
    let mut fallback_model = c.model.clone();
    for b in &bounds {
        if b.gens.is_empty() {
            continue;
        }
        let mut ts =
            sv1::AntigravityTurnStat { turn: b.turn_num, step_index: b.step_start.max(0) as u32, ..Default::default() };
        let (mut turn_out, mut turn_dur, mut turn_stream) = (0u64, 0u64, 0u64);
        let mut first_ttft: Option<u64> = None;
        let mut turn_at: Time = None;
        for g in &b.gens {
            if !g.model_name.is_empty() {
                ts.model = g.model_name.clone();
                fallback_model = g.model_name.clone();
            }
            ts.uncached_input_tokens += g.input_tokens;
            ts.cache_read_tokens += g.cache_read_tokens;
            ts.cache_write_tokens += g.cache_write_tokens;
            ts.output_tokens += g.output_tokens;
            ts.thinking_tokens += g.thinking_tokens;

            let mut used = g.input_tokens + g.cache_read_tokens + g.cache_write_tokens;
            if used == 0
                && let Some(cx) = &g.context
            {
                used = cx.used_tokens;
            }
            if used > 0 {
                ts.context_tokens = used;
                let m_key = normalize_model_pricing_key(&g.model_name);
                if compacted(prev_used.get(&m_key).copied().unwrap_or(0), used) {
                    out.implicit_compactions += 1;
                }
                prev_used.insert(m_key, used);
            }

            let mdl = if g.model_name.is_empty() { &fallback_model } else { &g.model_name };
            if let Some(usd) =
                estimate_reference_cost(mdl, g.input_tokens, g.cache_read_tokens, g.cache_write_tokens, g.output_tokens)
            {
                ts.cost_usd += usd;
            }

            // When it ran, from its steps' times.
            let mut g_at: Time = None;
            let mut step_dur: u64 = 0;
            for si in &g.step_indices {
                let Some(st) = d.step_times.get(si) else { continue };
                if st.created.is_some() && (g_at.is_none() || st.created < g_at) {
                    g_at = st.created;
                }
                let end = st.finished.or(st.completed);
                if let (Some(c0), Some(e)) = (st.created, end)
                    && e > c0
                {
                    let dms = sub_millis(e, c0) as u64;
                    if dms > step_dur {
                        step_dur = dms;
                    }
                }
            }
            if g_at.is_some() && (turn_at.is_none() || g_at < turn_at) {
                turn_at = g_at;
            }
            if g_at.is_some() && g_at > out.last_req_at {
                out.last_req_at = g_at;
            }
            if g.has_ttft {
                if first_ttft.is_none() {
                    first_ttft = Some(g.ttft_ms);
                }
                if g.output_tokens > 0 {
                    out.ttft_sum += g.ttft_ms;
                    out.ttft_count += 1;
                }
            }
            if g.has_streaming {
                turn_stream += g.streaming_ms;
            }
            let sp =
                compute_speed_sample(g.output_tokens, g.ttft_ms, g.streaming_ms, step_dur, g.has_ttft, g.has_streaming);
            if sp.output_tokens > 0 && sp.tps_duration_ms > 0 {
                out.samples.push(sp);
                turn_out += sp.output_tokens;
                turn_dur += sp.tps_duration_ms;
                out.total_out += sp.output_tokens;
                out.total_dur += sp.tps_duration_ms;
            }
        }
        if ts.model.is_empty() {
            ts.model = fallback_model.clone();
        }
        let tot_in = ts.uncached_input_tokens + ts.cache_read_tokens + ts.cache_write_tokens;
        if tot_in > 0 {
            ts.cache_hit_percent = round1(ts.cache_read_tokens as f64 * 100.0 / tot_in as f64);
        }
        if let Some(f) = first_ttft {
            ts.ttft_ms = f;
        }
        if turn_stream > 0 {
            ts.streaming_ms = turn_stream;
        }
        if turn_dur > 0 && turn_out > 0 {
            ts.tokens_per_second = round1(turn_out as f64 * 1000.0 / turn_dur as f64);
        }
        if turn_at.is_none() {
            turn_at = b.at;
        }
        if let Some(t) = turn_at {
            ts.timestamp = MessageField::some(ts_of(t));
            if turn_at > out.last_req_at {
                out.last_req_at = turn_at;
            }
        }
        out.turns.push(ts);
    }
    out
}

fn build_turns_from_transcript(tr: &TrParsed) -> (Vec<sv1::AntigravityTurnStat>, Time, u32) {
    let mut turns = Vec::new();
    let mut last_req_at: Time = None;
    let mut implicit = 0u32;
    let mut prev_ctx: HashMap<String, u64> = HashMap::new();
    let mut fallback_model = tr.model.clone();
    for t in &tr.turns {
        if t.steps.is_empty() {
            continue;
        }
        let mut ts = sv1::AntigravityTurnStat {
            turn: t.turn_num as u32,
            step_index: t.step_start.max(0) as u32,
            ..Default::default()
        };
        let mut mdl = t.selected_mdl.clone();
        let mut turn_at: Time = None;
        for ps in &t.steps {
            if !ps.model.is_empty() {
                mdl = ps.model.clone();
                fallback_model = ps.model.clone();
            }
            ts.uncached_input_tokens += ps.input_tokens;
            ts.cache_read_tokens += ps.cache_read_tokens;
            ts.cache_write_tokens += ps.cache_write_tokens;
            ts.output_tokens += ps.output_tokens;
            ts.thinking_tokens += ps.thinking_tokens;
            let ctx = ps.input_tokens + ps.cache_read_tokens + ps.cache_write_tokens;
            if ctx > 0 {
                ts.context_tokens = ctx;
                let m_key = normalize_model_pricing_key(&mdl);
                if compacted(prev_ctx.get(&m_key).copied().unwrap_or(0), ctx) {
                    implicit += 1;
                }
                prev_ctx.insert(m_key, ctx);
            }
            if ps.at.is_some() {
                if turn_at.is_none() {
                    turn_at = ps.at;
                }
                if ps.at > last_req_at {
                    last_req_at = ps.at;
                }
            }
        }
        if mdl.is_empty() {
            mdl = fallback_model.clone();
        }
        ts.model = mdl.clone();
        let tot_in = ts.uncached_input_tokens + ts.cache_read_tokens + ts.cache_write_tokens;
        if tot_in > 0 {
            ts.cache_hit_percent = round1(ts.cache_read_tokens as f64 * 100.0 / tot_in as f64);
        }
        if let Some(usd) = estimate_reference_cost(
            &mdl,
            ts.uncached_input_tokens,
            ts.cache_read_tokens,
            ts.cache_write_tokens,
            ts.output_tokens,
        ) {
            ts.cost_usd = usd;
        }
        if turn_at.is_none() {
            turn_at = t.started_at;
        }
        if let Some(at) = turn_at {
            ts.timestamp = MessageField::some(ts_of(at));
            if turn_at > last_req_at {
                last_req_at = turn_at;
            }
        }
        if let (Some(s), Some(e)) = (t.started_at, t.completed_at)
            && e > s
            && ts.output_tokens > 0
        {
            let dur = sub_millis(e, s) as u64;
            if dur > 0 {
                ts.tokens_per_second = round1(ts.output_tokens as f64 * 1000.0 / dur as f64);
            }
        }
        turns.push(ts);
    }
    (turns, last_req_at, implicit)
}

/// The stats (and cache status) of an Aide-managed Antigravity session from
/// its events, merged with the app's archive of it when providerRef (or
/// sessionID) is there in archiveFolders.
pub fn compute_stats_from_events(
    session_id: &str,
    model: &str,
    events: &[sv1::SessionEvent],
    archive_folders: &[String],
    provider_ref: &str,
    auto_warmup: bool,
    now: SystemTime,
) -> sv1::AntigravitySessionStats {
    compute_stats_from_events_at(
        session_id,
        model,
        events,
        archive_folders,
        provider_ref,
        auto_warmup,
        system_time(now),
    )
}

pub(crate) fn compute_stats_from_events_at(
    session_id: &str,
    model: &str,
    events: &[sv1::SessionEvent],
    archive_folders: &[String],
    provider_ref: &str,
    auto_warmup: bool,
    now: i128,
) -> sv1::AntigravitySessionStats {
    let mut ref_id = provider_ref.trim();
    if ref_id.is_empty() {
        ref_id = session_id.trim();
    }
    let mut archive: Option<sv1::AntigravitySessionStats> = None;
    if !archive_folders.is_empty()
        && is_id(ref_id)
        && let Ok((_, _, st)) = read_folders_at(archive_folders, ref_id, now)
        && !st.source.is_empty()
    {
        archive = Some(st);
    }

    let mut acp_turns: Vec<sv1::AntigravityTurnStat> = Vec::new();
    let mut samples: Vec<SpeedSample> = Vec::new();
    let (mut ttft_sum, mut ttft_count, mut total_out, mut total_dur) = (0u64, 0u64, 0u64, 0u64);
    let (mut warmup_count, mut warmup_in, mut warmup_out, mut warmup_cost) = (0u32, 0u64, 0u64, 0.0f64);
    let (mut last_req_at, mut last_turn_start): (Time, Time) = (None, None);
    let mut implicit = 0u32;
    let mut prev_ctx: HashMap<String, u64> = HashMap::new();
    let mut cur_turn: u32 = 0;

    let mut effective_model = model.trim().to_string();
    if effective_model.is_empty()
        && let Some(a) = &archive
    {
        effective_model = a.model.clone();
    }

    for ev in events {
        let ev_at: Time = ev.ts.as_option().map(|_| as_time(&ev.ts));
        match &ev.kind {
            Some(Kind::TurnStarted(k)) => {
                cur_turn = k.turn;
                if ev_at.is_some() {
                    last_turn_start = ev_at;
                }
            }
            Some(Kind::UserMessage(_)) => {
                if ev_at.is_some() {
                    last_turn_start = ev_at;
                }
            }
            Some(Kind::CacheWarmup(cw)) => {
                if cw.error.is_empty() {
                    warmup_count += 1;
                    if ev_at.is_some() && ev_at > last_req_at {
                        last_req_at = ev_at;
                    }
                }
                if let Some(u) = cw.usage.as_option() {
                    warmup_in += u.input_tokens;
                    warmup_out += u.output_tokens;
                    if u.cost_usd > 0.0 {
                        warmup_cost += u.cost_usd;
                    } else {
                        let mut cached = u.cache_read_tokens + u.cache_write_tokens;
                        let mut read = u.cache_read_tokens;
                        if read == 0 && cw.hit && u.input_tokens > u.cache_write_tokens {
                            read = u.input_tokens - u.cache_write_tokens;
                            cached = read + u.cache_write_tokens;
                        }
                        let uncached = u.input_tokens.saturating_sub(cached);
                        if let Some(usd) = estimate_reference_cost(
                            &effective_model,
                            uncached,
                            read,
                            u.cache_write_tokens,
                            u.output_tokens,
                        ) {
                            warmup_cost += usd;
                        }
                    }
                }
            }
            Some(Kind::TurnCompleted(tc)) => {
                let Some(u) = tc.usage.as_option() else { continue };
                let mut turn = tc.turn;
                if turn == 0 {
                    cur_turn += 1;
                    turn = cur_turn;
                }
                // In ACP sessions, Usage.InputTokens is the whole prompt
                // (uncached + cache reads + cache writes).
                let cached_total = u.cache_read_tokens + u.cache_write_tokens;
                let uncached = u.input_tokens.saturating_sub(cached_total);
                let ctx = if u.context_tokens == 0 { uncached + cached_total } else { u.context_tokens };
                let mut ts = sv1::AntigravityTurnStat {
                    turn,
                    step_index: ev.seq as u32,
                    model: effective_model.clone(),
                    uncached_input_tokens: uncached,
                    cache_read_tokens: u.cache_read_tokens,
                    cache_write_tokens: u.cache_write_tokens,
                    output_tokens: u.output_tokens,
                    thinking_tokens: u.thinking_tokens,
                    context_tokens: ctx,
                    ttft_ms: u.ttft_ms,
                    streaming_ms: u.streaming_ms,
                    ..Default::default()
                };
                let tot_in = uncached + cached_total;
                if tot_in > 0 {
                    ts.cache_hit_percent = round1(u.cache_read_tokens as f64 * 100.0 / tot_in as f64);
                }
                if ctx > 0 {
                    let m_key = normalize_model_pricing_key(&effective_model);
                    if compacted(prev_ctx.get(&m_key).copied().unwrap_or(0), ctx) {
                        implicit += 1;
                    }
                    prev_ctx.insert(m_key, ctx);
                }
                if u.cost_usd > 0.0 {
                    ts.cost_usd = u.cost_usd;
                } else if let Some(usd) = estimate_reference_cost(
                    &effective_model,
                    uncached,
                    u.cache_read_tokens,
                    u.cache_write_tokens,
                    u.output_tokens,
                ) {
                    ts.cost_usd = usd;
                }
                let mut explicit_dur = 0u64;
                if let (Some(s), Some(e)) = (last_turn_start, ev_at)
                    && e > s
                {
                    explicit_dur = sub_millis(e, s) as u64;
                }
                let (has_ttft, has_stream) = (u.ttft_ms > 0, u.streaming_ms > 0);
                if has_ttft && u.output_tokens > 0 {
                    ttft_sum += u.ttft_ms;
                    ttft_count += 1;
                }
                let sp = compute_speed_sample(
                    u.output_tokens,
                    u.ttft_ms,
                    u.streaming_ms,
                    explicit_dur,
                    has_ttft,
                    has_stream,
                );
                if sp.output_tokens > 0 && sp.tps_duration_ms > 0 {
                    ts.tokens_per_second = sp.tps;
                    samples.push(sp);
                    total_out += sp.output_tokens;
                    total_dur += sp.tps_duration_ms;
                }
                let req_time = last_turn_start.or(ev_at);
                ts.timestamp = ts_field(req_time);
                if ev_at.is_some() && ev_at > last_req_at {
                    last_req_at = ev_at;
                } else if req_time.is_some() && req_time > last_req_at {
                    last_req_at = req_time;
                }
                acp_turns.push(ts);
                last_turn_start = None;
            }
            _ => {}
        }
    }

    // The archive's stats, with the warmups over them, while the events
    // have no turn's usage yet.
    if let Some(mut out) = archive.clone()
        && acp_turns.is_empty()
    {
        out.session_id = session_id.into();
        out.warmup_count = warmup_count;
        out.warmup_input_tokens = warmup_in;
        out.warmup_output_tokens = warmup_out;
        out.reference_cost_usd += warmup_cost;
        if out.model.is_empty() {
            out.model = effective_model.clone();
        }
        let prev_last = out.cache_status.as_option().map_or(0, |c| as_time(&c.last_request_at));
        if last_req_at.is_some_and(|t| t > prev_last) {
            let (cause, wasted) = out
                .cache_status
                .as_option()
                .map_or((String::new(), 0), |c| (c.last_drop_cause.clone(), c.last_drop_wasted_tokens));
            out.cache_status = MessageField::some(build_cache_status(
                CacheArgs {
                    context_tokens: out.context_used_tokens,
                    last_req_at,
                    warmup_count,
                    warmup_in,
                    warmup_out,
                    auto_warmup,
                    last_drop_cause: &cause,
                    last_drop_wasted: wasted,
                    unavailable_reason: "",
                },
                now,
            ));
        } else if let Some(cs) = out.cache_status.as_option_mut() {
            cs.warmup_count = warmup_count;
            cs.warmup_input_tokens = warmup_in;
            cs.warmup_output_tokens = warmup_out;
            cs.auto_warmup = auto_warmup;
        }
        return out;
    }

    let mut stats = sv1::AntigravitySessionStats {
        session_id: session_id.into(),
        source: if archive.is_some() { "merged" } else { "acp" }.into(),
        model: effective_model.clone(),
        warmup_count,
        warmup_input_tokens: warmup_in,
        warmup_output_tokens: warmup_out,
        ..Default::default()
    };
    for ts in &acp_turns {
        stats.uncached_input_tokens += ts.uncached_input_tokens;
        stats.cache_read_tokens += ts.cache_read_tokens;
        stats.cache_write_tokens += ts.cache_write_tokens;
        stats.output_tokens += ts.output_tokens;
        stats.thinking_tokens += ts.thinking_tokens;
        stats.reference_cost_usd += ts.cost_usd;
    }
    stats.reference_cost_usd += warmup_cost;
    let tot_in = stats.uncached_input_tokens + stats.cache_read_tokens + stats.cache_write_tokens;
    if tot_in > 0 {
        stats.cache_hit_percent = round1(stats.cache_read_tokens as f64 * 100.0 / tot_in as f64);
    }
    if let Some(last) = acp_turns.last() {
        stats.context_used_tokens = last.context_tokens;
    }
    stats.turns = acp_turns;
    if let Some(a) = &archive {
        if !a.context_categories.is_empty() {
            stats.context_categories = a.context_categories.clone();
        }
        if a.context_max_tokens > 0 {
            stats.context_max_tokens = a.context_max_tokens;
        }
        if !a.compactions.is_empty() {
            stats.compactions = a.compactions.clone();
        }
    }
    if stats.context_max_tokens == 0 && !effective_model.is_empty() && stats.context_used_tokens > 0 {
        stats.context_max_tokens = estimate_model_context_window(&effective_model);
    }
    stats.compaction_count = (stats.compactions.len() as u32).max(implicit);
    if ttft_count > 0 {
        stats.avg_ttft_ms = (ttft_sum as f64 / ttft_count as f64).round() as u64;
    } else if let Some(a) = archive.as_ref().filter(|a| a.avg_ttft_ms > 0) {
        stats.avg_ttft_ms = a.avg_ttft_ms;
    }
    if total_dur > 0 && total_out > 0 {
        stats.tokens_per_second = round1(total_out as f64 * 1000.0 / total_dur as f64);
    } else if let Some(a) = archive.as_ref().filter(|a| a.tokens_per_second > 0.0) {
        stats.tokens_per_second = a.tokens_per_second;
    }
    let peak = robust_peak_tps(&samples);
    if peak > 0.0 {
        stats.peak_tokens_per_second = peak;
    } else if let Some(a) = archive.as_ref().filter(|a| a.peak_tokens_per_second > 0.0) {
        stats.peak_tokens_per_second = a.peak_tokens_per_second;
    }
    let comp_steps: std::collections::HashSet<u32> = stats.compactions.iter().map(|c| c.step_index).collect();
    let (anom, last_cause, last_wasted) = annotate_turn_cache_anomalies(&mut stats.turns, &comp_steps);
    stats.cache_anomaly_count = anom;
    stats.cache_status = MessageField::some(build_cache_status(
        CacheArgs {
            context_tokens: stats.context_used_tokens,
            last_req_at,
            warmup_count,
            warmup_in,
            warmup_out,
            auto_warmup,
            last_drop_cause: &last_cause,
            last_drop_wasted: last_wasted,
            unavailable_reason: "",
        },
        now,
    ));
    stats
}

pub(crate) fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
