//! A conversation's transcript (brain/<id>/.system_generated/logs/
//! transcript_full.jsonl, #207) as Go's encoding/json reads its lines, and
//! the annotations file's title.

use std::collections::HashMap;
use std::sync::LazyLock;

use aide_proto::aide::session::v1 as sv1;
use regex::Regex;

use super::db::{StepTiming, file_path};
use super::{ConvItem, ItemKind, Time, go_lower, slice_utf8_safe, unix};
use crate::agytools::gojson::{self, Val, field_name_matches};

/// `trPlannerStep`: a reply's model and token counts.
#[derive(Clone, Debug, Default)]
pub(crate) struct PlannerStep {
    pub at: Time,
    pub model: String,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
}

/// `trTurnRange`: one user turn's steps.
#[derive(Clone, Debug, Default)]
pub(crate) struct TurnRange {
    pub turn_num: i64,
    pub step_start: i64,
    pub step_end: i64,
    pub started_at: Time,
    pub completed_at: Time,
    pub selected_mdl: String,
    pub steps: Vec<PlannerStep>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TrParsed {
    pub items: Vec<ConvItem>,
    pub turns: Vec<TurnRange>,
    pub cwd: String,
    pub model: String,
    pub err_cnt: u32,
}

/// A JSON value's text as written (`json.RawMessage`); empty when absent.
type Raw = Vec<u8>;

#[derive(Default)]
struct ToolCallLine {
    id: String,
    call_id: String,
    name: String,
    args: Raw,
}

/// `transcriptStep`: one line as json.Unmarshal fills the struct.
#[derive(Default)]
struct Step {
    typ: String,
    source: String,
    step_index: Option<i64>,
    step_index2: Option<i64>,
    model: String,
    input_tokens: Raw,
    cache_read_tokens: Raw,
    cache_write_tokens: Raw,
    output_tokens: Raw,
    thinking_tokens: Raw,
    tool_calls: Vec<ToolCallLine>,
    content: Raw,
    response: Raw,
    error: Raw,
    created_at: Raw,
    created2: Raw,
}

// --- Raw values: a valid JSON text's members as written ---

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// The end of the (valid) JSON value at i.
fn skip_value(b: &[u8], i: usize) -> usize {
    match b[i] {
        b'"' => {
            let mut j = i + 1;
            while b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            j + 1
        }
        b'{' | b'[' => {
            let mut j = skip_ws(b, i + 1);
            if b[j] == b'}' || b[j] == b']' {
                return j + 1;
            }
            loop {
                if b[i] == b'{' {
                    j = skip_ws(b, skip_value(b, j));
                    j = skip_ws(b, j + 1); // ':'
                }
                j = skip_ws(b, skip_value(b, j));
                if b[j] == b',' {
                    j = skip_ws(b, j + 1);
                } else {
                    return j + 1;
                }
            }
        }
        _ => {
            let mut j = i;
            while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                j += 1;
            }
            j
        }
    }
}

/// The values of a (valid) JSON object's members, as written, in order.
fn raw_members(b: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let i = skip_ws(b, 0);
    if b.get(i) != Some(&b'{') {
        return out;
    }
    let mut j = skip_ws(b, i + 1);
    if b[j] == b'}' {
        return out;
    }
    loop {
        j = skip_ws(b, skip_value(b, j));
        j = skip_ws(b, j + 1);
        let end = skip_value(b, j);
        out.push(&b[j..end]);
        j = skip_ws(b, end);
        if b[j] != b',' {
            return out;
        }
        j = skip_ws(b, j + 1);
    }
}

/// The elements of a (valid) JSON array, as written.
fn raw_elems(b: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut j = skip_ws(b, 1);
    if b[j] == b']' {
        return out;
    }
    loop {
        let end = skip_value(b, j);
        out.push(&b[j..end]);
        j = skip_ws(b, end);
        if b[j] != b',' {
            return out;
        }
        j = skip_ws(b, j + 1);
    }
}

/// The struct field a member named key fills: exactly, else as Go folds
/// names.
fn field<'a>(key: &str, fields: &[&'a str]) -> Option<&'a str> {
    fields.iter().find(|f| **f == key).or_else(|| fields.iter().find(|f| field_name_matches(key, f))).copied()
}

const NOT_JSON: &str = "not JSON";

fn str_field(v: &Val, out: &mut String) -> Result<(), &'static str> {
    match v {
        Val::Null => Ok(()),
        Val::Str(s) => {
            *out = s.clone();
            Ok(())
        }
        _ => Err(NOT_JSON),
    }
}

fn int_field(v: &Val, out: &mut Option<i64>) -> Result<(), &'static str> {
    match v {
        Val::Null => *out = None,
        Val::Num(n) => *out = Some(n.parse::<i64>().map_err(|_| NOT_JSON)?),
        _ => return Err(NOT_JSON),
    }
    Ok(())
}

/// json.Unmarshal of a line into `transcriptStep`: Err on any error.
fn unmarshal_step(line: &[u8]) -> Result<Step, &'static str> {
    let v = gojson::parse(line).map_err(|_| NOT_JSON)?;
    let mut s = Step::default();
    let members = match &v {
        Val::Null => return Ok(s),
        Val::Obj(m) => m,
        _ => return Err(NOT_JSON),
    };
    const FIELDS: [&str; 16] = [
        "type",
        "source",
        "step_index",
        "stepIndex",
        "model",
        "input_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "output_tokens",
        "thinking_tokens",
        "tool_calls",
        "content",
        "response",
        "error",
        "created_at",
        "createdAt",
    ];
    let raws = raw_members(line);
    for ((k, val), raw) in members.iter().zip(raws) {
        let Some(f) = field(k, &FIELDS) else { continue };
        match f {
            "type" => str_field(val, &mut s.typ)?,
            "source" => str_field(val, &mut s.source)?,
            "model" => str_field(val, &mut s.model)?,
            "step_index" => int_field(val, &mut s.step_index)?,
            "stepIndex" => int_field(val, &mut s.step_index2)?,
            "tool_calls" => match val {
                Val::Null => s.tool_calls = Vec::new(),
                Val::Arr(elems) => {
                    s.tool_calls = Vec::with_capacity(elems.len());
                    for (e, er) in elems.iter().zip(raw_elems(raw)) {
                        s.tool_calls.push(unmarshal_tool_call(e, er)?);
                    }
                }
                _ => return Err(NOT_JSON),
            },
            name => {
                let dst = match name {
                    "input_tokens" => &mut s.input_tokens,
                    "cache_read_tokens" => &mut s.cache_read_tokens,
                    "cache_write_tokens" => &mut s.cache_write_tokens,
                    "output_tokens" => &mut s.output_tokens,
                    "thinking_tokens" => &mut s.thinking_tokens,
                    "content" => &mut s.content,
                    "response" => &mut s.response,
                    "error" => &mut s.error,
                    "created_at" => &mut s.created_at,
                    _ => &mut s.created2,
                };
                *dst = raw.to_vec();
            }
        }
    }
    Ok(s)
}

fn unmarshal_tool_call(v: &Val, raw: &[u8]) -> Result<ToolCallLine, &'static str> {
    let mut tc = ToolCallLine::default();
    let members = match v {
        Val::Null => return Ok(tc),
        Val::Obj(m) => m,
        _ => return Err(NOT_JSON),
    };
    const FIELDS: [&str; 4] = ["id", "call_id", "name", "args"];
    for ((k, val), r) in members.iter().zip(raw_members(raw)) {
        match field(k, &FIELDS) {
            Some("id") => str_field(val, &mut tc.id)?,
            Some("call_id") => str_field(val, &mut tc.call_id)?,
            Some("name") => str_field(val, &mut tc.name)?,
            Some(_) => tc.args = r.to_vec(),
            None => {}
        }
    }
    Ok(tc)
}

/// Whether json.Unmarshal into `any` takes v: its numbers fit a float64.
fn any_ok(v: &Val) -> bool {
    match v {
        Val::Num(n) => n.parse::<f64>().is_ok_and(f64::is_finite),
        Val::Arr(a) => a.iter().all(any_ok),
        Val::Obj(m) => m.iter().all(|(_, v)| any_ok(v)),
        _ => true,
    }
}

/// json.Unmarshal of raw into `any`.
fn unmarshal_any(raw: &[u8]) -> Option<Val> {
    if raw.is_empty() {
        return None;
    }
    gojson::parse(raw).ok().filter(any_ok)
}

static USER_REQUEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<USER_REQUEST>(.*?)</USER_REQUEST>").unwrap());
static MODEL_SELECTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"changed setting `Model Selection` from .*? to ([^\r\n]+?)\.").unwrap());
static GENERIC_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(?:Created At|Completed At):[^\r\n]*\r?\n)+").unwrap());
static COMPLETED_AT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Completed At:[\t\n\x0C\r ]*([^\r\n]+)").unwrap());
static NON_ZERO_EXIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"The command exited with code [1-9][0-9]*").unwrap());

/// `unwrapUserRequest`: the text in <USER_REQUEST> tags, when there are
/// any.
pub(crate) fn unwrap_user_request(text: &str) -> String {
    let parts: Vec<&str> = USER_REQUEST
        .captures_iter(text)
        .map(|m| m.get(1).map_or("", |g| g.as_str()).trim())
        .filter(|p| !p.is_empty())
        .collect();
    if !parts.is_empty() {
        return parts.join("\n\n");
    }
    text.trim().to_string()
}

/// `stripGenericHeaders`: a tool output without the app's Created At /
/// Completed At lines, and its completion time.
fn strip_generic_headers(raw: &str) -> (String, Time) {
    let completed =
        COMPLETED_AT.captures(raw).and_then(|m| parse_rfc3339(m.get(1).map_or("", |g| g.as_str()).trim())).flatten();
    (GENERIC_HEADER.replace(raw, "").trim().to_string(), completed)
}

/// `readTranscriptFull`.
pub(crate) fn read_transcript_full(
    path: &str,
    db_times: Option<&HashMap<i64, StepTiming>>,
) -> Result<TrParsed, String> {
    let data = std::fs::read(path).map_err(|e| format!("open {path}: {}", aide_base::gofile::errno_text(&e)))?;
    let mut steps: Vec<Step> = Vec::new();
    let mut res = TrParsed::default();
    for (n, line) in data.split_inclusive(|&c| c == b'\n').enumerate() {
        let n = n + 1;
        if String::from_utf8_lossy(line).trim().is_empty() {
            continue;
        }
        let Ok(s) = unmarshal_step(line) else {
            return Err(format!("line {n} is not JSON: this version's format can't be read yet"));
        };
        if res.cwd.is_empty()
            && n <= 50
            && let Some(v) = unmarshal_any(line)
        {
            res.cwd = file_path(uri_in(&v));
        }
        steps.push(s);
    }

    let mut consumed_generic = vec![false; steps.len()];
    let mut cur_turn: Option<usize> = None;
    let mut selected_model = String::new();

    let step_index_of = |s: &Step, fallback: usize| -> (i64, bool) {
        match s.step_index.or(s.step_index2) {
            Some(i) => (i, true),
            None => (fallback as i64, false),
        }
    };
    let step_time_of = |s: &Step, idx: i64, has_idx: bool| -> Time {
        if has_idx
            && let Some(dt) = db_times.and_then(|m| m.get(&idx))
            && dt.created.is_some()
        {
            return dt.created;
        }
        json_time(&s.created_at).or_else(|| json_time(&s.created2))
    };

    for i in 0..steps.len() {
        if consumed_generic[i] {
            continue;
        }
        let s = &steps[i];
        let (step_idx, has_idx) = step_index_of(s, i);
        let at = step_time_of(s, step_idx, has_idx);
        let content = if s.content.is_empty() || s.content == b"null" { &s.response } else { &s.content };
        let raw_text = json_text(content);

        match s.typ.as_str() {
            "USER_INPUT" | "CORTEX_STEP_TYPE_USER_INPUT" => {
                if let Some(m) = MODEL_SELECTION.captures(&raw_text) {
                    selected_model = m.get(1).map_or("", |g| g.as_str()).trim().to_string();
                    if res.model.is_empty() {
                        res.model = selected_model.clone();
                    }
                }
                // Lines the system put in (#184) aren't the owner's.
                if !s.source.is_empty() && s.source != "USER_EXPLICIT" {
                    continue;
                }
                if raw_text.trim().starts_with("Error: The stream was interrupted") {
                    continue;
                }
                let text = unwrap_user_request(&raw_text);
                if text.is_empty() {
                    continue;
                }
                res.items.push(ConvItem::new(ItemKind::User, text, at, step_idx));
                res.turns.push(TurnRange {
                    turn_num: res.turns.len() as i64 + 1,
                    step_start: step_idx,
                    step_end: step_idx,
                    started_at: at,
                    selected_mdl: selected_model.clone(),
                    ..Default::default()
                });
                cur_turn = Some(res.turns.len() - 1);
            }
            "PLANNER_RESPONSE" | "CORTEX_STEP_TYPE_PLANNER_RESPONSE" => {
                if let Some(t) = cur_turn {
                    let t = &mut res.turns[t];
                    t.step_end = step_idx;
                    if at.is_some() && at > t.completed_at {
                        t.completed_at = at;
                    }
                }
                let mdl = s.model.trim().to_string();
                if !mdl.is_empty() {
                    res.model = mdl.clone();
                }
                let (in_tok, cr_tok, cw_tok, out_tok, th_tok) = (
                    json_uint64(&s.input_tokens),
                    json_uint64(&s.cache_read_tokens),
                    json_uint64(&s.cache_write_tokens),
                    json_uint64(&s.output_tokens),
                    json_uint64(&s.thinking_tokens),
                );
                let sum = in_tok.wrapping_add(cr_tok).wrapping_add(cw_tok).wrapping_add(out_tok).wrapping_add(th_tok);
                if let Some(t) = cur_turn
                    && (sum > 0 || !mdl.is_empty())
                {
                    res.turns[t].steps.push(PlannerStep {
                        at,
                        model: mdl,
                        input_tokens: in_tok,
                        cache_read_tokens: cr_tok,
                        cache_write_tokens: cw_tok,
                        output_tokens: out_tok,
                        thinking_tokens: th_tok,
                    });
                }
                if !raw_text.is_empty() {
                    res.items.push(ConvItem::new(ItemKind::Agent, raw_text, at, step_idx));
                }
                for (c, tc) in s.tool_calls.iter().enumerate() {
                    let mut call_id = tc.call_id.trim().to_string();
                    if call_id.is_empty() {
                        call_id = tc.id.trim().to_string();
                    }
                    if call_id.is_empty() {
                        call_id = format!("step-{step_idx}-tool-{c}");
                    }
                    let mut it = ConvItem::new(ItemKind::ToolCall, String::new(), at, step_idx);
                    it.tool_call = Some(build_tool_call_proto(&call_id, &tc.name, &tc.args));
                    res.items.push(it);

                    // The GENERIC step at i + 1 + c, when there is one, is its output.
                    let gen_idx = i + 1 + c;
                    if gen_idx < steps.len()
                        && matches!(steps[gen_idx].typ.as_str(), "GENERIC" | "CORTEX_STEP_TYPE_GENERIC")
                    {
                        consumed_generic[gen_idx] = true;
                        let gs = &steps[gen_idx];
                        let (g_idx, g_has) = step_index_of(gs, gen_idx);
                        let (cleaned, completed_at) = strip_generic_headers(&json_text(&gs.content));
                        let res_at = completed_at.or_else(|| step_time_of(gs, g_idx, g_has));
                        if let Some(t) = cur_turn {
                            let t = &mut res.turns[t];
                            t.step_end = g_idx;
                            if res_at.is_some() && res_at > t.completed_at {
                                t.completed_at = res_at;
                            }
                        }
                        let is_err = cleaned.starts_with("Encountered error")
                            || cleaned.starts_with("Error:")
                            || NON_ZERO_EXIT.is_match(&cleaned);
                        const MAX_RESULT_SUMMARY: usize = 16 << 10;
                        let summary = slice_utf8_safe(&cleaned, MAX_RESULT_SUMMARY).to_string();
                        let tr = sv1::ToolResult {
                            call_id: call_id.clone(),
                            truncated: cleaned.len() > MAX_RESULT_SUMMARY,
                            size: cleaned.len() as u64,
                            summary,
                            is_error: is_err,
                            ..Default::default()
                        };
                        let mut it = ConvItem::new(ItemKind::ToolResult, cleaned, res_at, g_idx);
                        it.tool_result = Some(tr);
                        res.items.push(it);
                    }
                }
            }
            "ERROR_MESSAGE" | "CORTEX_STEP_TYPE_ERROR_MESSAGE" => {
                let mut err_text = raw_text;
                if err_text.is_empty() {
                    err_text = json_text(&s.error);
                }
                if err_text.is_empty() {
                    err_text = "Antigravity reported an error step".into();
                }
                res.err_cnt += 1;
                if let Some(t) = cur_turn {
                    let t = &mut res.turns[t];
                    t.step_end = step_idx;
                    if at.is_some() && at > t.completed_at {
                        t.completed_at = at;
                    }
                }
                let mut it = ConvItem::new(ItemKind::Error, err_text.clone(), at, step_idx);
                it.err_msg = err_text;
                res.items.push(it);
            }
            _ => {}
        }
    }
    Ok(res)
}

/// `buildToolCallProto`.
fn build_tool_call_proto(call_id: &str, raw_name: &str, raw_args: &[u8]) -> sv1::ToolCall {
    let mut name = raw_name.trim().to_string();
    if name.is_empty() {
        name = "tool".into();
    }
    let args = unmarshal_any(raw_args);
    let args: &[(String, Val)] = match &args {
        Some(Val::Obj(m)) => m,
        _ => &[],
    };
    let str_arg = |keys: &[&str]| -> String {
        for k in keys {
            let Some(Val::Str(s)) = gojson::get(args, k) else { continue };
            let mut s = s.clone();
            if s.starts_with('"')
                && let Ok(Val::Str(unq)) = gojson::parse(s.as_bytes())
            {
                s = unq;
            }
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
        String::new()
    };

    let lower = go_lower(&name);
    let has = |subs: &[&str]| subs.iter().any(|s| lower.contains(s));
    let kind = if has(&["run_command", "command_status", "manage_task", "shell"]) {
        "shell"
    } else if has(&["view_file", "read_file", "list_dir", "quick_outline"]) {
        "read"
    } else if has(&["write_to_file", "write_file", "replace_file", "edit_file", "apply_edits"]) {
        "edit"
    } else if has(&["search", "find_by_name", "grep"]) {
        "search"
    } else if has(&["browse", "http", "fetch"]) {
        "network"
    } else if has(&["mcp"]) {
        "mcp"
    } else {
        "other"
    };

    let path_val = str_arg(&["AbsolutePath", "TargetFile", "Path", "DirectoryPath", "path"]);
    let cmd_val = str_arg(&["CommandLine", "command"]);
    let mut title = str_arg(&["toolSummary", "toolAction", "Description"]);
    if title.is_empty() {
        title = if !cmd_val.is_empty() {
            first_line(&cmd_val)
        } else if !path_val.is_empty() {
            let norm = path_val.replace('\\', "/");
            match norm.rfind('/') {
                Some(i) if i + 1 < norm.len() => norm[i + 1..].to_string(),
                _ => norm,
            }
        } else {
            str_arg(&["Query", "query", "Pattern", "pattern"])
        };
    }

    let raw = String::from_utf8_lossy(raw_args);
    let mut summary = raw.trim().to_string();
    if summary.is_empty() || summary == "null" || summary == "{}" {
        summary = title.clone();
    }
    let summary = slice_utf8_safe(&summary, 4096).to_string();
    sv1::ToolCall { call_id: call_id.into(), kind: kind.into(), name, summary, title, ..Default::default() }
}

/// `fmt.Sscan` of a string into a uint64: the number it starts with.
fn sscan_uint(s: &str) -> Option<u64> {
    const DEC: &[u8] = b"0123456789_";
    const OCT: &[u8] = b"01234567_";
    const BIN: &[u8] = b"01_";
    const HEX: &[u8] = b"0123456789aAbBcCdDeEfF_";
    let b = s.as_bytes();
    let (digits, mut i) = if b.first() == Some(&b'0') {
        match b.get(1) {
            Some(b'b' | b'B') => (BIN, 2),
            Some(b'o' | b'O') => (OCT, 2),
            Some(b'x' | b'X') => (HEX, 2),
            _ => (OCT, 1),
        }
    } else {
        if !b.first().is_some_and(|c| DEC.contains(c)) {
            return None;
        }
        (DEC, 0)
    };
    while i < b.len() && digits.contains(&b[i]) {
        i += 1;
    }
    parse_uint_base0(&s[..i])
}

/// strconv's `underscoreOK`.
fn underscore_ok(s: &str) -> bool {
    let b = s.as_bytes();
    let b = if matches!(b.first(), Some(b'-' | b'+')) { &b[1..] } else { b };
    let (mut saw, mut i, mut hex) = (b'^', 0, false);
    if b.len() >= 2 && b[0] == b'0' && matches!(b[1].to_ascii_lowercase(), b'b' | b'o' | b'x') {
        i = 2;
        saw = b'0';
        hex = b[1].eq_ignore_ascii_case(&b'x');
    }
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() || hex && (b'a'..=b'f').contains(&c.to_ascii_lowercase()) {
            saw = b'0';
        } else if c == b'_' {
            if saw != b'0' {
                return false;
            }
            saw = b'_';
        } else if saw == b'_' {
            return false;
        } else {
            saw = b'!';
        }
        i += 1;
    }
    saw != b'_'
}

/// `strconv.ParseUint(s, 0, 64)`.
fn parse_uint_base0(s0: &str) -> Option<u64> {
    if s0.is_empty() {
        return None;
    }
    let b = s0.as_bytes();
    let (base, body): (u64, &[u8]) = if b[0] == b'0' {
        match b.get(1).map(u8::to_ascii_lowercase) {
            Some(b'b') if b.len() >= 3 => (2, &b[2..]),
            Some(b'o') if b.len() >= 3 => (8, &b[2..]),
            Some(b'x') if b.len() >= 3 => (16, &b[2..]),
            _ => (8, &b[1..]),
        }
    } else {
        (10, b)
    };
    let mut n: u64 = 0;
    let mut underscores = false;
    for &c in body {
        let d = match c {
            b'_' => {
                underscores = true;
                continue;
            }
            b'0'..=b'9' => c - b'0',
            c if c.is_ascii_alphabetic() => c.to_ascii_lowercase() - b'a' + 10,
            _ => return None,
        };
        if u64::from(d) >= base {
            return None;
        }
        n = n.checked_mul(base)?.checked_add(u64::from(d))?;
    }
    if underscores && !underscore_ok(s0) {
        return None;
    }
    Some(n)
}

/// `jsonUint64`: a token count as the log writes it.
fn json_uint64(raw: &[u8]) -> u64 {
    if raw.is_empty() || raw == b"null" {
        return 0;
    }
    let Ok(v) = gojson::parse(raw) else { return 0 };
    match &v {
        Val::Num(n) => {
            if let Ok(u) = n.parse::<u64>() {
                return u;
            }
            match n.parse::<f64>() {
                Ok(f) if f.is_finite() && f > 0.0 => f as u64,
                _ => 0,
            }
        }
        Val::Str(s) => sscan_uint(s.trim()).unwrap_or(0),
        _ => 0,
    }
}

/// `jsonText`: the text a log field holds.
fn json_text(raw: &[u8]) -> String {
    unmarshal_any(raw).map_or_else(String::new, |v| text_of(&v))
}

/// `textOf`: a string; an object's text, value, response, content,
/// userResponse or message; a list's, a line each.
fn text_of(v: &Val) -> String {
    match v {
        Val::Str(s) => s.trim().to_string(),
        Val::Obj(m) => {
            for k in ["text", "value", "response", "content", "userResponse", "message"] {
                if let Some(x) = gojson::get(m, k) {
                    let t = text_of(x);
                    if !t.is_empty() {
                        return t;
                    }
                }
            }
            String::new()
        }
        Val::Arr(a) => a.iter().map(text_of).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// `fmt.Sscan` of a string into a float64: the decimal number it starts
/// with.
fn sscan_float(s: &str) -> Option<f64> {
    let b = s.trim_start().as_bytes();
    let mut i = 0;
    let take = |i: &mut usize, set: &[u8]| {
        while *i < b.len() && set.contains(&b[*i]) {
            *i += 1;
        }
    };
    if matches!(b.first(), Some(b'+' | b'-')) {
        i = 1;
    }
    let lower: Vec<u8> = b[i..].iter().take(3).map(u8::to_ascii_lowercase).collect();
    if lower == b"nan" || lower == b"inf" {
        i += 3;
    } else {
        take(&mut i, b"0123456789_");
        if b.get(i) == Some(&b'.') {
            i += 1;
            take(&mut i, b"0123456789_");
        }
        if matches!(b.get(i), Some(b'e' | b'E')) {
            i += 1;
            if matches!(b.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            take(&mut i, b"0123456789_");
        }
    }
    let tok = std::str::from_utf8(&b[..i]).ok()?;
    if tok.contains('_') && !underscore_ok(tok) {
        return None;
    }
    tok.replace('_', "").parse::<f64>().ok()
}

/// `jsonTime`: a time as the log writes it: RFC 3339, {seconds, nanos}, or
/// seconds or milliseconds since 1970.
fn json_time(raw: &[u8]) -> Time {
    let v = unmarshal_any(raw)?;
    let num = |f: f64| -> Time {
        if f <= 0.0 {
            return None;
        }
        let ms = if f > 1e10 { f as i64 } else { (f * 1000.0) as i64 };
        unix(ms.div_euclid(1000), ms.rem_euclid(1000) * 1_000_000)
    };
    match &v {
        Val::Str(s) => parse_rfc3339(s.trim()).flatten(),
        Val::Num(n) => num(n.parse::<f64>().ok()?),
        Val::Obj(m) => {
            let mut secs = match gojson::get(m, "seconds") {
                Some(Val::Num(n)) => n.parse::<f64>().unwrap_or(0.0),
                _ => 0.0,
            };
            if let Some(Val::Str(s)) = gojson::get(m, "seconds")
                && let Some(f) = sscan_float(s)
            {
                secs = f;
            }
            let nanos = match gojson::get(m, "nanos") {
                Some(Val::Num(n)) => n.parse::<f64>().unwrap_or(0.0),
                _ => 0.0,
            };
            if secs > 0.0 { unix(secs as i64, nanos as i64) } else { None }
        }
        _ => None,
    }
}

fn days_in(month: i64, year: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `time.Parse(time.RFC3339Nano, s)`: None when it doesn't parse; Some(t),
/// t None for Go's zero time.
pub(crate) fn parse_rfc3339(s: &str) -> Option<Time> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |r: std::ops::Range<usize>, lo: i64, hi: i64| -> Option<i64> {
        let d = &b[r];
        if !d.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let v = std::str::from_utf8(d).ok()?.parse::<i64>().ok()?;
        (lo..=hi).contains(&v).then_some(v)
    };
    let year = num(0..4, 0, 9999)?;
    let month = num(5..7, 1, 12)?;
    let day = num(8..10, 1, days_in(month, year))?;
    let (hour, min, sec) = (num(11..13, 0, 23)?, num(14..16, 0, 59)?, num(17..19, 0, 59)?);
    if !(b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':') {
        return None;
    }
    let mut rest = &b[19..];
    let mut nsec: i64 = 0;
    if rest.len() >= 2 && rest[0] == b'.' && rest[1].is_ascii_digit() {
        let mut n = 2;
        while n < rest.len() && rest[n].is_ascii_digit() {
            n += 1;
        }
        let digits = &rest[1..n.min(10)];
        let mut v: i64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
        for _ in digits.len()..9 {
            v *= 10;
        }
        nsec = v;
        rest = &rest[n..];
    }
    let mut secs = days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec;
    if !(rest.len() == 1 && rest[0] == b'Z') {
        if rest.len() != 6 {
            return None;
        }
        let r = |i: std::ops::Range<usize>, hi: i64| -> Option<i64> {
            let d = &rest[i];
            if !d.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let v = std::str::from_utf8(d).ok()?.parse::<i64>().ok()?;
            (v <= hi).then_some(v)
        };
        let (hr, mm) = (r(1..3, 23)?, r(4..6, 59)?);
        if !((rest[0] == b'-' || rest[0] == b'+') && rest[3] == b':') {
            return None;
        }
        let off = (hr * 60 + mm) * 60;
        secs -= if rest[0] == b'-' { -off } else { off };
    }
    Some(unix(secs, nsec))
}

/// `uriIn`: the first file:// URI anywhere in a decoded JSON value (an
/// object's members by sorted name).
fn uri_in(v: &Val) -> &str {
    match v {
        Val::Str(s) if s.starts_with("file://") => s,
        Val::Obj(m) => {
            let mut keys: Vec<&str> = m.iter().map(|(k, _)| k.as_str()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                if let Some(x) = gojson::get(m, k) {
                    let u = uri_in(x);
                    if !u.is_empty() {
                        return u;
                    }
                }
            }
            ""
        }
        Val::Arr(a) => a.iter().map(uri_in).find(|u| !u.is_empty()).unwrap_or(""),
        _ => "",
    }
}

/// `annotationTitle`: the title in an annotations file (protobuf text:
/// title: "…").
pub(crate) fn annotation_title(path: &str) -> String {
    static TITLE: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        regex::bytes::Regex::new(r#"(?-u)\btitle[\t\n\x0C\r ]*:[\t\n\x0C\r ]*"((?:\\.|[^"\\])*)""#).unwrap()
    });
    let Ok(b) = std::fs::read(path) else { return String::new() };
    if b.len() > 1 << 20 {
        return String::new();
    }
    let Some(m) = TITLE.captures(&b) else { return String::new() };
    let t = unescape_text(m.get(1).map_or(&[][..], |g| g.as_bytes()));
    String::from_utf8_lossy(&t).trim().to_string()
}

/// `unescapeText`: undoes protobuf text format's string escapes (\n, \",
/// \\, octal and hex bytes); s as it is when that isn't UTF-8.
fn unescape_text(s: &[u8]) -> Vec<u8> {
    if !s.contains(&b'\\') {
        return s.to_vec();
    }
    let hex = |c: u8| -> i32 {
        match c {
            b'a'..=b'f' => i32::from(c - b'a') + 10,
            b'A'..=b'F' => i32::from(c - b'A') + 10,
            _ => i32::from(c) - i32::from(b'0'),
        }
    };
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c != b'\\' || i + 1 >= s.len() {
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        match s[i] {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'x' => {
                let (mut v, mut n) = (0i32, 0);
                while n < 2 && i + 1 < s.len() && s[i + 1].is_ascii_hexdigit() {
                    i += 1;
                    v = v * 16 + hex(s[i]);
                    n += 1;
                }
                out.push(v as u8);
            }
            e @ b'0'..=b'7' => {
                let mut v = i32::from(e - b'0');
                let mut n = 1;
                while n < 3 && i + 1 < s.len() && (b'0'..=b'7').contains(&s[i + 1]) {
                    i += 1;
                    v = v * 8 + i32::from(s[i] - b'0');
                    n += 1;
                }
                out.push(v as u8);
            }
            e => out.push(e),
        }
        i += 1;
    }
    if std::str::from_utf8(&out).is_err() {
        return s.to_vec();
    }
    out
}

/// `firstLine`: a text's first line that isn't blank, at most 120
/// characters.
pub(crate) fn first_line(s: &str) -> String {
    for l in s.split('\n') {
        let l = l.trim();
        if !l.is_empty() {
            return l.chars().take(120).collect();
        }
    }
    String::new()
}
