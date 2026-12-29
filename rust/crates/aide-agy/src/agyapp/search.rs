//! Searching the app's archive and Aide's Antigravity sessions (`search.go`,
//! ticket #208): hits with 200-character snippets, their match's place in
//! UTF-16 units, and the turn and event to jump to.

use std::collections::HashSet;
use std::io::Read;
use std::sync::LazyLock;

use aide_proto::aide::{machine::v1 as mv1, session::v1 as sv1};
use regex::Regex;
use sv1::__buffa::oneof::session_event::Kind;

use super::{Conv, ItemKind, find_folders, go_lower, modified, read_conv, ts_field};
use crate::agytools::gojson::{self, Val};

const DEFAULT_SEARCH_LIMIT: i64 = 40;
const MAX_SEARCH_LIMIT: i64 = 200;
const DEFAULT_MAX_PER_SESSION: i64 = 5;
const SNIPPET_MAX_RUNES: usize = 200;

static CODE_FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```[^\n]*\n(.*?)```").unwrap());

struct Candidate {
    kind: &'static str,
    text: String,
}

/// Searches the app's conversations in folders (their transcripts and
/// databases), up to limit hits.
pub fn search_archive(
    folders: &[String],
    query: &str,
    scope: &str,
    limit: i64,
    exclude_ids: &HashSet<String>,
) -> Vec<mv1::AntigravitySearchHit> {
    let clean_q = collapse_spaces(query);
    if clean_q.is_empty() {
        return Vec::new();
    }
    let scope = normalize_search_scope(scope);
    let limit = if limit <= 0 { DEFAULT_SEARCH_LIMIT } else { limit.min(MAX_SEARCH_LIMIT) } as usize;

    let mut by_id = find_folders(folders);
    by_id.retain(|id, _| !exclude_ids.contains(id));
    let mut entries: Vec<_> = by_id
        .into_iter()
        .filter(|(_, f)| !(f.db.is_empty() && f.transcript.is_empty()))
        .map(|(id, f)| {
            let m = modified(&f);
            (id, f, m)
        })
        .collect();
    entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    let q_lower = to_lower_runes(&clean_q);
    let mut hits = Vec::new();
    let per_conv_cap = 8usize.max(limit.min(20));
    for (id, f, _) in &entries {
        if hits.len() >= limit {
            break;
        }
        // A raw case-insensitive look first when the transcript is all there is.
        if f.db.is_empty() && !f.transcript.is_empty() && !transcript_may_contain_query(&f.transcript, &clean_q) {
            continue;
        }
        let c = read_conv(id, f);
        if c.source.is_empty() || c.items.is_empty() {
            continue;
        }
        for h in search_conv_items(&c, &q_lower, scope, per_conv_cap) {
            hits.push(h);
            if hits.len() >= limit {
                break;
            }
        }
    }
    hits
}

fn search_conv_items(c: &Conv, q: &[char], scope: &str, max_hits: usize) -> Vec<mv1::AntigravitySearchHit> {
    let want_text = scope == "all" || scope == "text";
    let want_code = scope == "all" || scope == "code";
    let mut hits = Vec::new();
    let mut cur_turn: u32 = 0;
    for (idx, it) in c.items.iter().enumerate() {
        if it.kind == ItemKind::User {
            cur_turn += 1;
        }
        for cand in candidates_from_item(it, want_text, want_code) {
            let Some((snippet, mi, ml)) = build_search_snippet(&cand.text, q, SNIPPET_MAX_RUNES) else { continue };
            hits.push(mv1::AntigravitySearchHit {
                session_id: c.id.clone(),
                is_app_session: true,
                title: c.title.clone(),
                turn: cur_turn.max(1),
                event_seq: idx as u64 + 1,
                step_index: it.step_idx.max(0) as u32,
                kind: cand.kind.into(),
                snippet,
                match_index: mi,
                match_length: ml,
                cwd: c.cwd.clone(),
                timestamp: ts_field(it.at.or(c.modified)),
                ..Default::default()
            });
            // One hit an item (a code or command block before the prose around it).
            break;
        }
    }
    keep_last_reversed(hits, max_hits)
}

fn keep_last_reversed<T>(mut hits: Vec<T>, max: usize) -> Vec<T> {
    if hits.len() > max {
        hits.drain(..hits.len() - max);
    }
    hits.reverse();
    hits
}

fn candidates_from_item(it: &super::ConvItem, want_text: bool, want_code: bool) -> Vec<Candidate> {
    let mut out = Vec::new();
    match it.kind {
        ItemKind::User | ItemKind::Agent => {
            if want_code {
                out.extend(extract_fenced_blocks(&it.text).into_iter().map(|text| Candidate { kind: "code", text }));
            }
            if want_text && !it.text.is_empty() {
                let kind = if it.kind == ItemKind::User { "prompt" } else { "response" };
                out.push(Candidate { kind, text: it.text.clone() });
            }
        }
        ItemKind::ToolCall => {
            if want_code && let Some(tc) = &it.tool_call {
                let cmd = extract_tool_command_text(tc);
                if !cmd.is_empty() {
                    out.push(Candidate { kind: "command", text: cmd });
                }
            }
        }
        ItemKind::ToolResult => {
            if want_code && let Some(tr) = &it.tool_result {
                let mut raw: &str = if it.text.is_empty() { &tr.summary } else { &it.text };
                if let Some(i) = raw.find("Command output:") {
                    raw = &raw[i + "Command output:".len()..];
                }
                if let Some(i) = raw.find("\nOutput:\n") {
                    raw = &raw[i + "\nOutput:\n".len()..];
                }
                let raw = raw.trim();
                if !raw.is_empty() {
                    out.push(Candidate { kind: "output", text: raw.into() });
                }
            }
        }
        ItemKind::Error => {}
    }
    out
}

/// Searches an Aide-managed Antigravity session's events, up to
/// max_per_session hits with their turn and event.
pub fn search_session_events(
    s: &sv1::Session,
    events: &[sv1::SessionEvent],
    query: &str,
    scope: &str,
    max_per_session: i64,
) -> Vec<mv1::AntigravitySearchHit> {
    let clean_q = collapse_spaces(query);
    if clean_q.is_empty() || events.is_empty() {
        return Vec::new();
    }
    let scope = normalize_search_scope(scope);
    let want_text = scope == "all" || scope == "text";
    let want_code = scope == "all" || scope == "code";
    let max = if max_per_session <= 0 { DEFAULT_MAX_PER_SESSION } else { max_per_session } as usize;
    let q = to_lower_runes(&clean_q);
    let mut hits = Vec::new();
    let mut cur_turn: u32 = 0;
    for ev in events {
        let mut cands = Vec::new();
        let code_and = |cands: &mut Vec<Candidate>, txt: &str, kind: &'static str| {
            if want_code {
                cands.extend(extract_fenced_blocks(txt).into_iter().map(|text| Candidate { kind: "code", text }));
            }
            if want_text && !txt.is_empty() {
                cands.push(Candidate { kind, text: txt.into() });
            }
        };
        match &ev.kind {
            Some(Kind::TurnStarted(t)) => {
                if t.turn > 0 {
                    cur_turn = t.turn;
                }
                continue;
            }
            Some(Kind::UserMessage(m)) => {
                cur_turn += 1;
                code_and(&mut cands, &m.text, "prompt");
            }
            Some(Kind::AgentMessage(m)) => code_and(&mut cands, &m.text, "response"),
            Some(Kind::ToolCall(tc)) => {
                if want_code {
                    let cmd = extract_tool_command_text(tc);
                    if !cmd.is_empty() {
                        cands.push(Candidate { kind: "command", text: cmd });
                    }
                }
            }
            Some(Kind::ToolResult(tr)) => {
                let txt = tr.summary.trim();
                if want_code && !txt.is_empty() {
                    cands.push(Candidate { kind: "output", text: txt.into() });
                }
            }
            _ => continue,
        }
        for cand in cands {
            let Some((snippet, mi, ml)) = build_search_snippet(&cand.text, &q, SNIPPET_MAX_RUNES) else { continue };
            let timestamp = if ev.ts.is_set() { ev.ts.clone() } else { s.updated_at.clone() };
            hits.push(mv1::AntigravitySearchHit {
                session_id: s.session_id.clone(),
                is_app_session: false,
                title: s.title.clone(),
                turn: cur_turn.max(1),
                event_seq: ev.seq,
                kind: cand.kind.into(),
                snippet,
                match_index: mi,
                match_length: ml,
                timestamp,
                ..Default::default()
            });
            break;
        }
    }
    keep_last_reversed(hits, max)
}

fn normalize_search_scope(scope: &str) -> &'static str {
    match go_lower(scope.trim()).as_str() {
        "text" => "text",
        "code" => "code",
        _ => "all",
    }
}

fn extract_fenced_blocks(text: &str) -> Vec<String> {
    if !text.contains("```") {
        return Vec::new();
    }
    CODE_FENCE
        .captures_iter(text)
        .map(|m| m.get(1).map_or("", |g| g.as_str()).trim().to_string())
        .filter(|b| !b.is_empty())
        .collect()
}

/// `extractToolCommandText`: the command a shell tool call ran.
fn extract_tool_command_text(tc: &sv1::ToolCall) -> String {
    let name = go_lower(&tc.name);
    let is_shell = tc.kind == "shell" || ["run_command", "exec", "bash", "shell"].iter().any(|s| name.contains(s));
    if !is_shell {
        return String::new();
    }
    let sum = tc.summary.trim();
    if sum.starts_with('{')
        && let Ok(v) = gojson::parse(sum.as_bytes())
        && let Val::Obj(m) = &v
        && m.iter().all(|(_, v)| any_number_ok(v))
    {
        for k in ["CommandLine", "command", "cmd"] {
            if let Some(Val::Str(s)) = gojson::get(m, k)
                && !s.trim().is_empty()
            {
                let mut s = s.trim().to_string();
                if s.starts_with('"')
                    && let Ok(Val::Str(unq)) = gojson::parse(s.as_bytes())
                {
                    s = unq;
                }
                return s.trim().to_string();
            }
        }
    }
    if !sum.is_empty() && !sum.starts_with('{') {
        return sum.to_string();
    }
    tc.title.trim().to_string()
}

fn any_number_ok(v: &Val) -> bool {
    match v {
        Val::Num(n) => n.parse::<f64>().is_ok_and(f64::is_finite),
        Val::Arr(a) => a.iter().all(any_number_ok),
        Val::Obj(m) => m.iter().all(|(_, v)| any_number_ok(v)),
        _ => true,
    }
}

fn word_can_be_json_escaped(w: &str) -> bool {
    w.bytes().any(|c| !(0x20..0x80).contains(&c) || matches!(c, b'"' | b'\\' | b'<' | b'>' | b'&'))
}

/// `transcriptMayContainQuery`: whether the transcript file holds each of
/// the query's words (those JSON writes as they are), ASCII case folded;
/// read in 256 KiB chunks.
fn transcript_may_contain_query(path: &str, clean_q: &str) -> bool {
    let words: Vec<Vec<u8>> =
        clean_q.split_whitespace().filter(|w| !word_can_be_json_escaped(w)).map(|w| go_lower(w).into_bytes()).collect();
    if words.is_empty() {
        return true;
    }
    let max_word = words.iter().map(Vec::len).max().unwrap_or(0);
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    if f.metadata().map_or(true, |m| m.len() == 0) {
        return false;
    }
    let mut found = vec![false; words.len()];
    let mut remaining = words.len();
    const CHUNK: usize = 256 << 10;
    let overlap = max_word.min(CHUNK / 2);
    let mut buf = vec![0u8; overlap + CHUNK];
    let mut carry = 0;
    loop {
        let n = match f.read(&mut buf[carry..]) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        };
        if n == 0 {
            break;
        }
        let window = &buf[..carry + n];
        for (i, w) in words.iter().enumerate() {
            if !found[i] && bytes_contains_ascii_fold(window, w) {
                found[i] = true;
                remaining -= 1;
                if remaining == 0 {
                    return true;
                }
            }
        }
        if overlap > 0 {
            let len = window.len();
            if len >= overlap {
                buf.copy_within(len - overlap..len, 0);
                carry = overlap;
            } else {
                carry = len;
            }
        }
    }
    remaining == 0
}

fn bytes_contains_ascii_fold(haystack: &[u8], needle_lower: &[u8]) -> bool {
    needle_lower.is_empty()
        || haystack
            .windows(needle_lower.len())
            .any(|w| w.iter().zip(needle_lower).all(|(h, n)| h.to_ascii_lowercase() == *n))
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn to_lower_runes(s: &str) -> Vec<char> {
    s.chars().map(aide_base::unicode::to_lower).collect()
}

/// `buildSearchSnippet`: the text with its spaces collapsed, cut to at
/// most max characters around q's first case-insensitive match; and the
/// match's place and length in UTF-16 units.
fn build_search_snippet(source: &str, q: &[char], max_runes: usize) -> Option<(String, u32, u32)> {
    let clean = collapse_spaces(source);
    if clean.is_empty() || q.is_empty() {
        return None;
    }
    let runes: Vec<char> = clean.chars().collect();
    if runes.len() < q.len() {
        return None;
    }
    let lower = aide_base::unicode::to_lower;
    let m = (0..=runes.len() - q.len()).find(|&i| (0..q.len()).all(|k| lower(runes[i + k]) == q[k]))?;
    let q_len = q.len();
    let half = 24i64.max((max_runes as i64 - q_len as i64) / 2) as usize;
    let mut start = m.saturating_sub(half);
    let mut end = runes.len().min(start + max_runes);
    if end < m + q_len {
        end = runes.len().min(m + q_len);
    }
    if end - start < max_runes && start > 0 {
        start = end.saturating_sub(max_runes);
    }
    let prefix = if start > 0 { "…" } else { "" };
    let suffix = if end < runes.len() { "…" } else { "" };
    let before: String = runes[start..m].iter().collect();
    let matched: String = runes[m..m + q_len].iter().collect();
    let after: String = runes[m + q_len..end].iter().collect();
    let idx = utf16_units(prefix) + utf16_units(&before);
    let len = utf16_units(&matched);
    Some((format!("{prefix}{before}{matched}{after}{suffix}"), idx, len))
}

fn utf16_units(s: &str) -> u32 {
    s.chars().map(|c| c.len_utf16() as u32).sum()
}
